//! Answering an agent's question from Slack (Next 61).
//!
//! A person links their Slack account once: signed in to Maidan, they name it,
//! and whoever holds that account confirms with a button only it is sent. So
//! the member comes from Maidan and the Slack account from Slack's signature,
//! and neither side can claim the other alone.
//!
//! From then on a question that would notify them also reaches them as a direct
//! message with a button for each option. A click is answered as the console's
//! is, by the same function, and the message it posts says it came through
//! Slack. A question that would send something out has no buttons, and neither
//! has an approval gate: those are read and decided in the console.

use axum::{
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Extension, Json,
};
use maidan_auth::{capability::MEMBER_SELF, capability::WORKSPACE_READ, AuthContext};
use maidan_types::{
    Attribution, ConnectionSurface, EgressKind, EgressOutbox, EgressTarget, InboundScope, Member,
    MemberId, MemberKind, MessageOrigin, MessageProvenance, NewEgressOutbox, NewQuestionAnswer,
    QuestionId, SlackAccount, SlackAccountRequest, SlackUser, ThreadId, ThreadQuestion,
    WorkspaceId,
};
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::dto::LinkSlackAccount;
use crate::error::ApiError;
use crate::extract::{ApiJson, ApiPath, ApiText};
use crate::routes::{cap, ensure_own_personal_state, requested_member, ApiResult};
use crate::state::AppState;

/// `PUT /members/:id/slack-account`: ask to answer questions from a Slack
/// account. Slack sends that account a button, and nothing is linked before it
/// is pressed. A person's own, by themselves.
pub async fn link_slack_account(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiPath(id): ApiPath<Uuid>,
    ApiJson(body): ApiJson<LinkSlackAccount>,
) -> ApiResult<(StatusCode, Json<SlackAccount>)> {
    cap(&auth, MEMBER_SELF)?;
    let member = requested_member(&state, &auth, MemberId(id)).await?;
    ensure_own_personal_state(&auth, member.id)?;
    if member.kind != MemberKind::Human || auth.actor_id() != member.id {
        return Err(ApiError::Forbidden(
            "only a person, acting for themselves, links a Slack account".into(),
        ));
    }
    let slack_user_id =
        maidan_types::slack_user_id(&body.slack_user_id).map_err(ApiError::BadRequest)?;
    let sender = match state.slack_for(member.workspace_id).await {
        Ok(Some(found)) => found.sender,
        Ok(None) => {
            return Err(ApiError::Conflict(
                "this workspace has not connected Slack".into(),
            ));
        }
        Err(err) => {
            tracing::warn!(error = %err, "slack account: no sender");
            return Err(ApiError::Conflict(
                "this workspace's Slack connection cannot be read".into(),
            ));
        }
    };
    let workspace = state.store.get_workspace(member.workspace_id).await?;
    let asked = SlackAccountRequest {
        id: Uuid::now_v7(),
        slack_user_id: slack_user_id.clone(),
    };
    let request = asked.id;
    // Stored first: a button that reaches Slack names a request that exists,
    // and the minute between two of them holds whatever Slack answers.
    let account = state
        .store
        .request_slack_account(member.workspace_id, member.id, asked)
        .await?;
    let text = format!(
        "{} (@{}) wants to answer questions in the Maidan workspace {} from this Slack account. \
         What you answer here will be recorded as theirs. If this is not you, do nothing.",
        shown_name(&member),
        member.handle,
        workspace.name,
    );
    let blocks = json!([
        section(&text),
        { "type": "actions", "elements": [button("Yes, this is me", &format!("link:{request}"), true)] },
    ]);
    if let Err(err) = sender
        .post_blocks(&slack_user_id, &escaped(&text), &blocks)
        .await
    {
        return Err(ApiError::Conflict(format!(
            "Slack did not take the confirmation: {err}"
        )));
    }
    Ok((StatusCode::ACCEPTED, Json(account)))
}

/// `GET /members/:id/slack-account`: the account and whether it was confirmed,
/// or `404`. Self-only.
pub async fn get_slack_account(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiPath(id): ApiPath<Uuid>,
) -> ApiResult<Json<SlackAccount>> {
    cap(&auth, WORKSPACE_READ)?;
    let member = requested_member(&state, &auth, MemberId(id)).await?;
    ensure_own_personal_state(&auth, member.id)?;
    state
        .store
        .get_slack_account(member.id)
        .await?
        .map(Json)
        .ok_or(ApiError::NotFound)
}

/// `DELETE /members/:id/slack-account`. Self-only.
pub async fn unlink_slack_account(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiPath(id): ApiPath<Uuid>,
) -> ApiResult<StatusCode> {
    cap(&auth, MEMBER_SELF)?;
    let member = requested_member(&state, &auth, MemberId(id)).await?;
    ensure_own_personal_state(&auth, member.id)?;
    if !state.store.remove_slack_account(member.id).await? {
        return Err(ApiError::NotFound);
    }
    Ok(StatusCode::NO_CONTENT)
}

/// Queue the thread's open question for `member_id`'s Slack account, if they
/// confirmed one. The queue is unique on the event and the account, so every
/// replica may call this. Best effort: the question is in Needs you either way.
pub(crate) async fn queue_question(
    state: &AppState,
    workspace_id: WorkspaceId,
    member_id: MemberId,
    thread_id: ThreadId,
    source_log_id: i64,
) {
    let queued = async {
        let Some(account) = state.store.get_slack_account(member_id).await? else {
            return Ok(());
        };
        if account.confirmed_at.is_none() {
            return Ok(());
        }
        let Some(question) = state.store.get_thread_question(thread_id).await? else {
            return Ok(());
        };
        if question.answer.is_some() || question.asked_by == member_id {
            return Ok(());
        }
        state
            .store
            .enqueue_egress(NewEgressOutbox {
                workspace_id,
                thread_id,
                source_log_id,
                target: EgressTarget::Slack {
                    channel_id: account.slack_user_id,
                    thread_ts: None,
                },
                body: format!("{} {}", question.id.0, member_id.0),
                kind: EgressKind::Question,
            })
            .await
            .map(drop)
    };
    let done: Result<(), maidan_store::StoreError> = queued.await;
    if let Err(err) = done {
        tracing::warn!(thread_id = %thread_id.0, error = %err, "slack question: not queued");
    }
}

/// A queued question as it is sent, or why it no longer is.
pub(crate) struct Outgoing {
    pub text: String,
    pub blocks: Value,
}

/// Read a queued question again at the time of sending: it may have been
/// answered or replaced, the account unlinked, or the member have lost the
/// thread since.
pub(crate) async fn outgoing(
    state: &AppState,
    entry: &EgressOutbox,
    slack_user_id: &str,
) -> Result<Result<Outgoing, String>, maidan_store::StoreError> {
    let gone = |why: &str| Ok(Err(why.to_owned()));
    let mut ids = entry
        .body
        .split(' ')
        .map(|id| Uuid::parse_str(id).unwrap_or_default());
    let (id, member_id) = (
        QuestionId(ids.next().unwrap_or_default()),
        MemberId(ids.next().unwrap_or_default()),
    );
    let linked = state
        .store
        .get_slack_account(member_id)
        .await?
        .is_some_and(|a| a.confirmed_at.is_some() && a.slack_user_id == slack_user_id);
    if !linked {
        return gone("the Slack account was unlinked before the question was sent");
    }
    let Some(question) = open_question(state, entry.thread_id, id).await? else {
        return gone("the question was answered or replaced before it was sent");
    };
    let readable = maidan_auth::member_can_access_thread(
        state.store.as_ref(),
        entry.workspace_id,
        member_id,
        entry.thread_id,
    )
    .await
    .unwrap_or(false);
    if !readable {
        return gone("the member can no longer read the task");
    }
    let thread = state.store.get_thread(entry.thread_id).await?;
    let title = thread.title.unwrap_or_else(|| "a task".into());
    let asker = state
        .store
        .get_member_in(entry.workspace_id, question.asked_by)
        .await?;
    Ok(Ok(asked(
        &question,
        &title,
        &shown_name(&asker),
        needs_you(state).as_deref(),
    )))
}

async fn open_question(
    state: &AppState,
    thread_id: ThreadId,
    id: QuestionId,
) -> Result<Option<ThreadQuestion>, maidan_store::StoreError> {
    Ok(state
        .store
        .get_thread_question(thread_id)
        .await?
        .filter(|q| q.id == id && q.answer.is_none()))
}

/// The message a question becomes. Everything an agent wrote is plain text,
/// which Slack neither formats nor reads a mention in.
fn asked(question: &ThreadQuestion, title: &str, asker: &str, console: Option<&str>) -> Outgoing {
    let ask = &question.ask;
    let mut choices = String::new();
    for (i, option) in ask.options.iter().enumerate() {
        if i > 0 {
            choices.push('\n');
        }
        choices.push_str(&option.label);
        if i == 0 {
            choices.push_str(" (recommended)");
        }
        if let Some(detail) = &option.detail {
            choices.push_str(&format!(": {detail}"));
        }
    }
    let mut blocks = vec![
        section(&format!("{asker} asks, on \u{201c}{title}\u{201d}:")),
        section(&question.question),
        section(&ask.why_now),
        section(&choices),
    ];
    let mut elements = Vec::new();
    if ask.draft.is_some() {
        blocks.push(section(
            "The answer decides what is sent out. Read it in Maidan first.",
        ));
    } else {
        for (i, option) in ask.options.iter().enumerate() {
            let value = format!("answer:{}:{}:{i}", question.thread_id.0, question.id.0);
            elements.push(button(&option.label, &value, i == 0));
        }
    }
    if let Some(url) = console {
        let mut open = button("Open in Maidan", "open", false);
        open["url"] = json!(url);
        elements.push(open);
    }
    if !elements.is_empty() {
        blocks.push(json!({ "type": "actions", "elements": elements }));
    }
    Outgoing {
        text: escaped(&format!("{asker} asks: {}", question.question)),
        blocks: Value::Array(blocks),
    }
}

/// Slack takes at most 3,000 characters in a section.
fn section(text: &str) -> Value {
    let text: String = text.chars().take(3000).collect();
    json!({ "type": "section", "text": { "type": "plain_text", "text": text, "emoji": false } })
}

/// `value` comes back with the click, and names the action too: Slack wants
/// each one in a message to differ.
fn button(label: &str, value: &str, primary: bool) -> Value {
    let label: String = label
        .chars()
        .take(maidan_types::QUESTION_LABEL_MAX_CHARS)
        .collect();
    let mut button = json!({
        "type": "button",
        "text": { "type": "plain_text", "text": label, "emoji": false },
        "action_id": value,
        "value": value,
    });
    if primary {
        button["style"] = json!("primary");
    }
    button
}

/// Text for the notification line, which Slack does read mentions in.
fn escaped(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn shown_name(member: &Member) -> String {
    member
        .display_name
        .clone()
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| member.handle.clone())
}

fn needs_you(state: &AppState) -> Option<String> {
    let origin = state.console_origin.as_ref()?;
    Some(format!("{origin}/ui/#/needs"))
}

/// A click, as Slack's `block_actions` payload names it.
#[derive(Deserialize)]
struct Interaction {
    #[serde(rename = "type")]
    kind: String,
    user: ClickUser,
    team: Option<ClickTeam>,
    container: Option<ClickedMessage>,
    #[serde(default)]
    actions: Vec<ClickAction>,
}

#[derive(Deserialize)]
struct ClickUser {
    id: String,
    team_id: Option<String>,
}

#[derive(Deserialize)]
struct ClickTeam {
    id: String,
}

#[derive(Deserialize)]
struct ClickedMessage {
    channel_id: Option<String>,
    message_ts: Option<String>,
}

#[derive(Deserialize)]
struct ClickAction {
    value: Option<String>,
}

/// What a button this server made says.
#[derive(Debug, PartialEq, Eq)]
enum Pressed {
    Link(Uuid),
    Answer {
        thread_id: ThreadId,
        question_id: QuestionId,
        option: u8,
    },
}

impl Pressed {
    fn read(value: &str) -> Option<Self> {
        let mut parts = value.split(':');
        let pressed = match parts.next()? {
            "link" => Self::Link(parts.next()?.parse().ok()?),
            "answer" => Self::Answer {
                thread_id: ThreadId(parts.next()?.parse().ok()?),
                question_id: QuestionId(parts.next()?.parse().ok()?),
                option: parts.next()?.parse().ok()?,
            },
            _ => return None,
        };
        parts.next().is_none().then_some(pressed)
    }
}

/// `POST /integrations/slack/interactive`: a button pressed in Slack, on the
/// server's own app. Signed like an event, and answered like one: `404` when
/// Slack is not configured, `401` on a bad signature.
pub async fn slack_interactive(
    State(state): State<AppState>,
    headers: HeaderMap,
    ApiText(body): ApiText,
) -> Response {
    let Some(cfg) = state.slack.as_ref() else {
        return ApiError::NotFound.into_response();
    };
    if !crate::slack::request_is_signed(&headers, &cfg.signing_secret, &body) {
        return ApiError::SignatureInvalid.into_response();
    }
    pressed(
        &state,
        InboundScope::Instance(ConnectionSurface::Slack),
        &body,
    )
    .await
}

/// `POST /workspaces/:wid/connections/slack/interactive`: the same for a
/// workspace's own Slack app, which reaches only that workspace.
pub async fn workspace_slack_interactive(
    State(state): State<AppState>,
    ApiPath(wid): ApiPath<Uuid>,
    headers: HeaderMap,
    ApiText(body): ApiText,
) -> Response {
    let workspace_id = WorkspaceId(wid);
    let Some(secret) =
        crate::inbound::stored_inbound_secret(&state, workspace_id, ConnectionSurface::Slack).await
    else {
        return ApiError::NotFound.into_response();
    };
    if !crate::slack::request_is_signed(&headers, &secret, &body) {
        return ApiError::SignatureInvalid.into_response();
    }
    pressed(&state, InboundScope::Workspace(workspace_id), &body).await
}

/// One verified interaction. Anything that is not a press of a button this
/// server made is acknowledged and dropped. Slack shows the person a warning
/// on any other status, so only a failure of the server's own answers one.
async fn pressed(state: &AppState, scope: InboundScope, body: &str) -> Response {
    let payload = url::form_urlencoded::parse(body.as_bytes())
        .find(|(name, _)| name == "payload")
        .map(|(_, value)| value.into_owned())
        .unwrap_or_default();
    let click: Interaction = match serde_json::from_str(&payload) {
        Ok(click) => click,
        Err(err) => {
            return ApiError::BadRequest(format!("invalid interaction payload: {err}"))
                .into_response();
        }
    };
    let pressed = click
        .actions
        .iter()
        .find_map(|a| Pressed::read(a.value.as_deref()?));
    let (Some(pressed), Some(team), "block_actions") = (pressed, &click.team, click.kind.as_str())
    else {
        return StatusCode::OK.into_response();
    };
    // A guest from another organization in a shared channel is not one of ours.
    if click.user.team_id.as_ref().is_some_and(|t| *t != team.id) {
        return StatusCode::OK.into_response();
    }
    let user = SlackUser {
        team_id: team.id.clone(),
        user_id: click.user.id.clone(),
    };
    let done = match pressed {
        Pressed::Link(request) => confirm(state, scope, request, &user).await,
        Pressed::Answer {
            thread_id,
            question_id,
            option,
        } => answer(state, scope, thread_id, question_id, option, &user).await,
    };
    let (workspace_id, said) = match done {
        Ok(Some(done)) => done,
        Ok(None) => return StatusCode::OK.into_response(),
        Err(err) => return err.into_response(),
    };
    if let Some(ClickedMessage {
        channel_id: Some(channel),
        message_ts: Some(ts),
    }) = click.container
    {
        // After the answer, which Slack waits three seconds for.
        let state = state.clone();
        maidan_store::attribution::spawn(async move {
            let Ok(Some(slack)) = state.slack_for(workspace_id).await else {
                return;
            };
            if let Err(err) = slack
                .sender
                .update_message(&channel, &ts, &escaped(&said))
                .await
            {
                tracing::warn!(error = %err, "slack answer: the message was not updated");
            }
        });
    }
    StatusCode::OK.into_response()
}

type Said = Option<(WorkspaceId, String)>;

async fn confirm(
    state: &AppState,
    scope: InboundScope,
    request: Uuid,
    user: &SlackUser,
) -> ApiResult<Said> {
    let Some(member_id) = state
        .store
        .confirm_slack_account(scope, request, user)
        .await?
    else {
        // Nobody's request, so nobody's message to change.
        return Ok(None);
    };
    let member = state.store.get_member(member_id).await?;
    crate::audit::record(
        state,
        maidan_types::NewAuditEvent {
            scope: maidan_types::AuditScope::Workspace(member.workspace_id),
            actor_id: Some(member_id),
            action: "slack_account.confirm".into(),
            target_kind: Some("member".into()),
            target_id: Some(member_id.0),
            metadata: json!({ "slack_user_id": user.user_id, "slack_team_id": user.team_id }),
        },
    )
    .await;
    let said = format!(
        "This Slack account now answers for {}. Questions that need you will arrive here.",
        shown_name(&member)
    );
    Ok(Some((member.workspace_id, said)))
}

/// Whether a request on `scope` may speak for `workspace_id`: whoever signs a
/// workspace's own requests signs for that workspace only, and the server's app
/// only for those it serves.
async fn serves(state: &AppState, scope: InboundScope, workspace_id: WorkspaceId) -> bool {
    match scope {
        InboundScope::Workspace(own) => own == workspace_id,
        InboundScope::Instance(_) => matches!(
            state.slack_for(workspace_id).await,
            Ok(Some(found)) if found.source == crate::connections::Source::Instance
        ),
    }
}

async fn answer(
    state: &AppState,
    scope: InboundScope,
    thread_id: ThreadId,
    question_id: QuestionId,
    option: u8,
    user: &SlackUser,
) -> ApiResult<Said> {
    let thread = match state.store.get_thread(thread_id).await {
        Ok(thread) => thread,
        Err(maidan_store::StoreError::NotFound) => return Ok(None),
        Err(err) => return Err(err.into()),
    };
    let workspace_id = state
        .store
        .get_channel(thread.channel_id)
        .await?
        .workspace_id;
    if !serves(state, scope, workspace_id).await {
        return Ok(None);
    }
    let instead = needs_you(state).map_or_else(String::new, |url| format!(" Open Maidan: {url}"));
    let Some(member_id) = state.store.slack_account_member(workspace_id, user).await? else {
        return Ok(Some((
            workspace_id,
            format!("Not recorded: this Slack account is not linked to Maidan.{instead}"),
        )));
    };
    let readable = maidan_auth::member_can_access_thread(
        state.store.as_ref(),
        workspace_id,
        member_id,
        thread_id,
    )
    .await?;
    if !readable {
        return Ok(Some((
            workspace_id,
            "Not recorded: you can no longer read this task.".into(),
        )));
    }
    // Its message had no button for this. A press that names one anyway was
    // not made there, and nothing is sent out on it.
    let question = open_question(state, thread_id, question_id).await?;
    if question.is_some_and(|q| q.ask.draft.is_some()) {
        return Ok(Some((
            workspace_id,
            format!("Not recorded: read what this would send first.{instead}"),
        )));
    }
    let attribution = Attribution {
        actor_id: member_id,
        subject_id: member_id,
        grant_id: None,
    };
    let answered = maidan_store::attribution::with_attribution(
        Some(attribution),
        crate::routes::post_question_answer(
            state,
            workspace_id,
            thread_id,
            question_id,
            NewQuestionAnswer {
                option: Some(option),
                text: None,
            },
            member_id,
            Some(MessageProvenance::delivered(
                MessageOrigin::Slack,
                format!("question:{}", question_id.0),
            )),
        ),
    )
    .await;
    let said = match answered {
        Ok(question) => {
            let label = question.answer.and_then(|a| a.label).unwrap_or_default();
            format!("{}\nYou answered: {label}", question.question)
        }
        Err(ApiError::Conflict(why) | ApiError::BadRequest(why)) => {
            format!("Not recorded: {why}.{instead}")
        }
        Err(err) => return Err(err),
    };
    Ok(Some((workspace_id, said)))
}
