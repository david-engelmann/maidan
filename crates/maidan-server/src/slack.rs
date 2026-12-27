//! Slack projector — ingress foundation.
//!
//! A *projector*, not a bot: it relays between a Slack channel and a Maidan
//! channel with **no LLM in Maidan** (Expansion Bets, Bet 1). This cluster
//! lands the ingress foundation — request-signature verification and the Slack
//! Events API `url_verification` handshake — so a Slack app can be pointed at
//! `POST /integrations/slack/events`. Channel-link mapping + message → thread
//! posting, and egress (Maidan → Slack), build on it.
//!
//! **Config-gated:** inert unless `MAIDAN_SLACK_SIGNING_SECRET` is set (the route
//! then returns `404`), so an unconfigured deployment is unchanged.

use axum::{
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Extension, Json,
};
use hmac::{Hmac, Mac};
use maidan_auth::{capability::WORKSPACE_READ, capability::WORKSPACE_WRITE, AuthContext};
use maidan_types::{
    ConnectionSurface, EgressKind, EgressTarget, ExternalRef, InboundScope, MessageOrigin,
    MessageProvenance, NewEgressOutbox, NewSlackChannelLink, SlackChannelLink, ThreadId,
    WorkspaceId,
};
use sha2::Sha256;

use crate::dto::LinkSlackChannel;
use crate::error::ApiError;
use crate::extract::{ApiJson, ApiPath, ApiText};
use crate::routes::{cap, ensure_workspace, ApiResult};
use crate::state::AppState;

type HmacSha256 = Hmac<Sha256>;

/// Reject a request whose `X-Slack-Request-Timestamp` is more than this far from
/// now (Slack's replay-protection recommendation).
const SLACK_MAX_SKEW_SECS: i64 = 300;

/// Slack app credentials. `signing_secret` verifies inbound requests; `bot_token`
/// (optional here) authorizes outbound Web API calls in the egress cluster (309).
#[derive(Clone)]
pub struct SlackConfig {
    pub signing_secret: String,
    pub bot_token: Option<String>,
}

// Written out rather than derived: the signing secret forges inbound requests
// and the bot token speaks as the app, so neither may reach a `{:?}`.
impl std::fmt::Debug for SlackConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SlackConfig")
            .field("signing_secret", &"***")
            .field("bot_token", &self.bot_token.as_ref().map(|_| "***"))
            .finish()
    }
}

/// `MAIDAN_SLACK_BOT_TOKEN`, the egress credential. Read on its own: egress
/// does not need the signing secret.
pub fn bot_token_from_env() -> Option<String> {
    std::env::var("MAIDAN_SLACK_BOT_TOKEN")
        .ok()
        .filter(|s| !s.is_empty())
}

impl SlackConfig {
    /// Build from the environment, or `None` when `MAIDAN_SLACK_SIGNING_SECRET` is
    /// unset — the projector is then disabled.
    pub fn from_env() -> Option<SlackConfig> {
        let signing_secret = std::env::var("MAIDAN_SLACK_SIGNING_SECRET")
            .ok()
            .filter(|s| !s.is_empty())?;
        let bot_token = std::env::var("MAIDAN_SLACK_BOT_TOKEN")
            .ok()
            .filter(|s| !s.is_empty());
        Some(SlackConfig {
            signing_secret,
            bot_token,
        })
    }
}

/// Compute the `X-Slack-Signature` a Slack sender produces for a request: Slack
/// signs `v0:{timestamp}:{body}` with the app signing secret and formats it
/// `v0={hex}`. The inverse of [`verify_slack_signature`] — useful for tests / mock
/// senders (Maidan is the receiver, so it only verifies in prod).
pub fn slack_signature(signing_secret: &str, timestamp: &str, body: &str) -> String {
    let mut mac = HmacSha256::new_from_slice(signing_secret.as_bytes())
        .unwrap_or_else(|_| unreachable!("HMAC-SHA256 accepts any key length"));
    mac.update(format!("v0:{timestamp}:{body}").as_bytes());
    format!("v0={}", hex::encode(mac.finalize().into_bytes()))
}

/// Verify a Slack request signature (see [`slack_signature`]). The timestamp must
/// be within ±5 min (replay protection); comparison is constant-time.
pub fn verify_slack_signature(
    signing_secret: &str,
    timestamp: &str,
    body: &str,
    signature: &str,
    now_unix: i64,
) -> bool {
    let ts: i64 = match timestamp.parse() {
        Ok(t) => t,
        Err(_) => return false,
    };
    if (now_unix - ts).abs() > SLACK_MAX_SKEW_SECS {
        return false;
    }
    let expected = slack_signature(signing_secret, timestamp, body);
    subtle::ConstantTimeEq::ct_eq(expected.as_bytes(), signature.as_bytes()).into()
}

/// `POST /integrations/slack/events` — the Slack Events API ingress. Returns
/// `404` when the projector is not configured, `401` on a bad signature, echoes
/// the `url_verification` challenge during app setup, and ACKs
/// `event_callback`s (message routing to a Maidan thread lands).
pub async fn slack_events(
    State(state): State<AppState>,
    headers: HeaderMap,
    ApiText(body): ApiText,
) -> Response {
    let Some(cfg) = state.slack.as_ref() else {
        return ApiError::NotFound.into_response();
    };
    if !request_is_signed(&headers, &cfg.signing_secret, &body) {
        return ApiError::SignatureInvalid.into_response();
    }
    handle_slack_event(
        &state,
        InboundScope::Instance(ConnectionSurface::Slack),
        &body,
    )
    .await
}

/// `POST /workspaces/:wid/connections/slack/events`: the same events on a
/// workspace's own URL, verified with the `signing_secret` the workspace
/// stored. `404` (one fixed answer) when the workspace is unknown, has no Slack
/// connection or stored no secret, so the three cannot be told apart. What it
/// accepts reaches only the workspace's own links.
pub async fn workspace_slack_events(
    State(state): State<AppState>,
    ApiPath(wid): ApiPath<uuid::Uuid>,
    headers: HeaderMap,
    ApiText(body): ApiText,
) -> Response {
    let workspace_id = WorkspaceId(wid);
    let Some(secret) =
        crate::inbound::stored_inbound_secret(&state, workspace_id, ConnectionSurface::Slack).await
    else {
        return ApiError::NotFound.into_response();
    };
    if !request_is_signed(&headers, &secret, &body) {
        return ApiError::SignatureInvalid.into_response();
    }
    handle_slack_event(&state, InboundScope::Workspace(workspace_id), &body).await
}

/// Whether the request carries Slack's signature of `body` under
/// `signing_secret`, inside the replay window.
pub(crate) fn request_is_signed(headers: &HeaderMap, signing_secret: &str, body: &str) -> bool {
    let timestamp = headers
        .get("x-slack-request-timestamp")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let signature = headers
        .get("x-slack-signature")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let now = chrono::Utc::now().timestamp();
    verify_slack_signature(signing_secret, timestamp, body, signature, now)
}

/// One verified Slack request, routed to the links `scope` reaches.
async fn handle_slack_event(state: &AppState, scope: InboundScope, body: &str) -> Response {
    let payload: serde_json::Value = match serde_json::from_str(body) {
        Ok(v) => v,
        Err(e) => {
            return ApiError::BadRequest(format!("invalid event payload: {e}")).into_response();
        }
    };
    match payload.get("type").and_then(|v| v.as_str()) {
        // App setup: echo the challenge so Slack accepts the events URL.
        Some("url_verification") => {
            let challenge = payload
                .get("challenge")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            Json(serde_json::json!({ "challenge": challenge })).into_response()
        }
        // A real event — route it, then ACK (Slack retries on non-200, and
        // after 3 s without an answer). The post is keyed on the event's
        // `event_id`, so a retry of an event that did post writes nothing.
        Some("event_callback") => {
            if let Some(event) = payload.get("event") {
                let team = payload.get("team_id").and_then(|v| v.as_str());
                let event_id = payload.get("event_id").and_then(|v| v.as_str());
                route_slack_event(state, scope, team, event_id, event).await;
            }
            StatusCode::OK.into_response()
        }
        _ => StatusCode::OK.into_response(),
    }
}

/// Route an inbound Slack event: a plain user `message` in a linked channel is
/// posted into the mapped Maidan thread. Best-effort — the ingress always ACKs.
/// Bot messages and subtype events (edits/deletes/joins) are skipped: only
/// plain user messages project, and skipping `bot_id` avoids echoing our own
/// egress back into Maidan. A message from another Slack team is skipped too.
///
/// The post is keyed on the envelope's `event_id` (RED-002), which Slack
/// keeps the same on every retry of one event and which every
/// `event_callback` carries. `client_msg_id` would not do: Slack sets it only
/// on a message typed in a Slack client, so a message a workflow or an app
/// posts for a user has none and would go unkeyed. An event without an
/// `event_id` is not posted, since nothing could tell its retry from it.
async fn route_slack_event(
    state: &AppState,
    scope: InboundScope,
    team: Option<&str>,
    event_id: Option<&str>,
    event: &serde_json::Value,
) {
    if event.get("type").and_then(|v| v.as_str()) != Some("message") {
        return;
    }
    let Some(event_id) = event_id.filter(|id| !id.is_empty()) else {
        return;
    };
    if event.get("bot_id").is_some() || event.get("subtype").is_some() {
        return;
    }
    if !from_the_installing_team(team, event) {
        return;
    }
    let (Some(slack_channel), Some(text)) = (
        event.get("channel").and_then(|v| v.as_str()),
        event.get("text").and_then(|v| v.as_str()),
    ) else {
        return;
    };
    let user = event
        .get("user")
        .and_then(|v| v.as_str())
        .unwrap_or("slack");
    // Every workspace the route serves that linked the channel hears of the
    // message, and no other does.
    let links = match state
        .store
        .list_slack_channel_links_for_channel(scope, slack_channel)
        .await
    {
        Ok(links) => links,
        Err(err) => {
            tracing::warn!(error = %err, "slack ingress: link lookup failed");
            return;
        }
    };
    for link in links {
        post_slack_message(state, &link, slack_channel, user, text, event_id).await;
    }
}

/// One link's copy of a Slack message, posted into its thread.
async fn post_slack_message(
    state: &AppState,
    link: &SlackChannelLink,
    slack_channel: &str,
    user: &str,
    text: &str,
    event_id: &str,
) {
    let new = maidan_types::NewMessage {
        thread_id: link.thread_id,
        author_id: link.member_id,
        body: format!("{user}: {text}"),
        metadata: serde_json::json!({ "slack": { "user": user, "channel": slack_channel } }),
        content: None,
    };
    // The provenance, not the metadata above, keeps egress from echoing the
    // message back to Slack: a member can write metadata, not provenance.
    let provenance = MessageProvenance::delivered(MessageOrigin::Slack, event_id);
    match state
        .store
        .post_bridged_message_with_event(new, provenance)
        .await
    {
        Ok(Some((_, stored))) => crate::routes::publish_stored(state, stored).await,
        Ok(None) => tracing::debug!(event_id, "slack ingress: event already delivered"),
        Err(err) => tracing::warn!(error = %err, "slack ingress: post failed"),
    }
}

/// Whether the sender belongs to the Slack team the app is installed in. The
/// message is posted as the member who linked the channel, so a Slack Connect
/// guest from another organization in a shared channel would otherwise speak
/// as that member (RED-001). Slack names the sender's team in `user_team`
/// (`team` on older payloads); a message that names neither is from the
/// installing team.
fn from_the_installing_team(team: Option<&str>, event: &serde_json::Value) -> bool {
    let sender_team = event
        .get("user_team")
        .or_else(|| event.get("team"))
        .and_then(|v| v.as_str());
    match sender_team {
        Some(sender) => team == Some(sender),
        None => true,
    }
}

/// A failed Slack Web API call.
#[derive(Debug, thiserror::Error)]
pub enum SlackError {
    #[error("slack http error: {0}")]
    Http(String),
    #[error("slack api error: {0}")]
    Api(String),
}

/// Slack's config-class `chat.postMessage` errors — the analogue of GitHub's
/// 401/403/404. Slack answers logically, not by status code, so the
/// discriminator is the error string. Notably **absent**: `ratelimited`,
/// `fatal_error` and `service_unavailable`, which are transient and must retry.
const SLACK_MISCONFIGURATION_ERRORS: &[&str] = &[
    // Credentials.
    "invalid_auth",
    "not_authed",
    "account_inactive",
    "token_revoked",
    "token_expired",
    "missing_scope",
    "not_allowed_token_type",
    "no_permission",
    // Destination.
    "channel_not_found",
    "not_in_channel",
    "is_archived",
    "restricted_action",
];

impl SlackError {
    /// Whether this failure is a misconfiguration rather than a transient fault
    /// — a revoked token, a missing scope, a channel the bot was removed from
    /// or that no longer exists. Retrying cannot fix any of them.
    pub fn is_misconfiguration(&self) -> bool {
        match self {
            Self::Http(_) => false,
            Self::Api(code) => SLACK_MISCONFIGURATION_ERRORS.contains(&code.as_str()),
        }
    }

    /// The message we wanted to edit is gone. Result delivery falls back to a
    /// new post (there is no Slack equivalent of the GitHub body marker).
    pub fn is_message_gone(&self) -> bool {
        matches!(self, Self::Api(code) if code == "message_not_found")
    }
}

/// Outbound Slack sender — `chat.postMessage` / `chat.update` in production, a
/// mock in tests.
#[async_trait::async_trait]
pub trait SlackSender: Send + Sync {
    /// Post a message, returning a handle on it so a later delivery can edit it
    /// in place. `thread_ts` replies inside an existing Slack thread instead of
    /// posting top-level.
    ///
    /// **`Ok(None)` means "posted, but we cannot address it."** Slack answered
    /// `ok: true` without a usable `ts`. That is not a failure — the message
    /// exists — and reporting it as one would make the worker retry and post a
    /// second copy. The caller simply has no ref to store.
    async fn post_message(
        &self,
        channel: &str,
        text: &str,
        thread_ts: Option<&str>,
    ) -> Result<Option<ExternalRef>, SlackError>;

    /// Post a message laid out in `blocks`, with `text` for the notification.
    /// A sender that lays nothing out posts the text.
    async fn post_blocks(
        &self,
        channel: &str,
        text: &str,
        blocks: &serde_json::Value,
    ) -> Result<Option<ExternalRef>, SlackError> {
        let _ = blocks;
        self.post_message(channel, text, None).await
    }

    /// Edit a message posted earlier, addressed by channel + `ts`. It becomes
    /// `text` alone: any buttons go.
    async fn update_message(&self, channel: &str, ts: &str, text: &str) -> Result<(), SlackError>;

    /// The host this sender posts to: its key in the shared retry budget.
    fn host(&self) -> String {
        "slack.com".to_string()
    }
}

/// The production [`SlackSender`]: posts via the Slack Web API `chat.postMessage`.
pub struct SlackWebClient {
    bot_token: String,
    /// API base, `https://slack.com` in production; overridable so the wire
    /// path can be tested against a loopback server.
    base_url: String,
    http: reqwest::Client,
}

impl SlackWebClient {
    pub fn new(bot_token: String) -> Self {
        Self::with_base_url(bot_token, "https://slack.com".to_string())
    }

    /// Build against a custom API base (test loopback server). `base_url` has no
    /// trailing slash; `/api/chat.postMessage` is appended.
    pub fn with_base_url(bot_token: String, base_url: String) -> Self {
        Self {
            bot_token,
            base_url,
            // `build` fails only where `Client::new` would panic: no TLS backend.
            http: crate::egress_http::bounded()
                .build()
                .unwrap_or_else(|_| reqwest::Client::new()),
        }
    }

    /// The name of the Slack workspace this client's token belongs to
    /// (`auth.test`): the one call a workspace's token is checked with before
    /// it is stored.
    pub async fn identity(&self) -> Result<String, SlackError> {
        let v = self.call("auth.test", serde_json::json!({})).await?;
        Ok(v.get("team")
            .and_then(|t| t.as_str())
            .filter(|t| !t.is_empty())
            .unwrap_or("Slack")
            .to_string())
    }

    async fn post(
        &self,
        channel: &str,
        payload: serde_json::Value,
    ) -> Result<Option<ExternalRef>, SlackError> {
        let v = self.call("chat.postMessage", payload).await?;
        // The message is posted either way — a missing `ts` costs us the ability
        // to edit it later, and must not be reported as a failed delivery.
        Ok(v.get("ts")
            .and_then(|t| t.as_str())
            .filter(|t| !t.is_empty())
            .map(|ts| ExternalRef::Slack {
                channel_id: channel.to_string(),
                ts: ts.to_string(),
            }))
    }

    /// Call a Slack Web API method and decode its envelope. Slack answers logical
    /// errors with HTTP 200 and `{"ok": false, "error": ...}`, so the status is not
    /// the signal — the body is.
    async fn call(
        &self,
        method: &str,
        payload: serde_json::Value,
    ) -> Result<serde_json::Value, SlackError> {
        let resp =
            crate::trace_context::stamp(self.http.post(format!("{}/api/{method}", self.base_url)))
                .bearer_auth(&self.bot_token)
                .json(&payload)
                .send()
                .await
                .map_err(|e| SlackError::Http(e.to_string()))?;
        let v: serde_json::Value = resp
            .json()
            .await
            .map_err(|e| SlackError::Http(e.to_string()))?;
        if v.get("ok").and_then(|b| b.as_bool()) == Some(true) {
            Ok(v)
        } else {
            Err(SlackError::Api(
                v.get("error")
                    .and_then(|e| e.as_str())
                    .unwrap_or("unknown")
                    .to_string(),
            ))
        }
    }
}

#[async_trait::async_trait]
impl SlackSender for SlackWebClient {
    fn host(&self) -> String {
        crate::retry_budget::host_of(&self.base_url).unwrap_or_else(|| "slack.com".to_string())
    }

    async fn post_message(
        &self,
        channel: &str,
        text: &str,
        thread_ts: Option<&str>,
    ) -> Result<Option<ExternalRef>, SlackError> {
        let mut payload = serde_json::json!({ "channel": channel, "text": text });
        // Omitted rather than sent as null: Slack treats an explicit null
        // `thread_ts` as an error, not as "top-level".
        if let Some(parent) = thread_ts {
            payload["thread_ts"] = serde_json::Value::String(parent.to_string());
        }
        self.post(channel, payload).await
    }

    async fn post_blocks(
        &self,
        channel: &str,
        text: &str,
        blocks: &serde_json::Value,
    ) -> Result<Option<ExternalRef>, SlackError> {
        let payload = serde_json::json!({ "channel": channel, "text": text, "blocks": blocks });
        self.post(channel, payload).await
    }

    async fn update_message(&self, channel: &str, ts: &str, text: &str) -> Result<(), SlackError> {
        self.call(
            "chat.update",
            // Without `blocks` Slack keeps the ones the message had.
            serde_json::json!({ "channel": channel, "ts": ts, "text": text, "blocks": [] }),
        )
        .await
        .map(|_| ())
    }
}

/// Slack projector egress: relay a Maidan message posted in a linked thread out
/// to its Slack channel — by *enqueueing* it on the egress outbox, which
/// [`egress_worker`](crate::egress_worker) drains with retry/backoff. Until
/// 377.2 this posted inline and a transient failure dropped the message.
///
/// No-op unless a [`SlackSender`] serves the linked workspace (the worker only
/// sends for one that is served, so queueing without one would pile up rows
/// nothing drains); **skips messages
/// that originated in Slack** (their server-set provenance) so a projected
/// inbound message is never echoed back — loop prevention.
///
/// `log_id` is the `maidan_events` row being routed. It is the dedup key
/// together with the target: every replica runs the notification router, so all
/// of them enqueue and exactly one row survives.
pub async fn route_message_to_slack(
    state: &AppState,
    log_id: i64,
    thread_id: maidan_types::ThreadId,
    message: &maidan_types::Message,
) {
    if !state.may_send_anywhere() {
        return;
    }
    // The server-set provenance, never `metadata`: a member could forge the
    // key to keep a message out of Slack, or strip it to echo one back.
    if MessageProvenance::is_from(message.provenance.as_ref(), MessageOrigin::Slack) {
        return; // originated in Slack — don't echo it back
    }
    let link = match state
        .store
        .get_slack_channel_link_by_thread(thread_id)
        .await
    {
        Ok(Some(l)) if l.disabled_at.is_none() => l,
        // Disabled by an auth/config-class failure: queueing into a link a
        // retry cannot fix only grows the dead-letter queue. Re-linking turns
        // it back on.
        Ok(Some(_)) => return,
        Ok(None) => return, // thread not linked to a Slack channel
        Err(err) => {
            tracing::warn!(error = %err, "slack egress: link lookup failed");
            return;
        }
    };
    // Queueing for a workspace no credential serves on Slack would only pile
    // up rows nothing sends. A connection that could not be read just now is
    // not that: the message is queued anyway, and the worker opens it again at
    // send time and retries or gives up. Dropping it here would lose it for
    // good, since the notification consumer does not retry.
    match state.slack_for(link.workspace_id).await {
        Ok(Some(_)) => {}
        Ok(None) => return,
        Err(err) => {
            tracing::warn!(error = %err, "slack egress: the workspace's connection could not be read, queueing anyway");
        }
    }
    let queued = state
        .store
        .enqueue_egress(NewEgressOutbox {
            workspace_id: link.workspace_id,
            thread_id,
            source_log_id: log_id,
            target: EgressTarget::Slack {
                channel_id: link.slack_channel_id,
                thread_ts: None,
            },
            body: message.body.clone(),
            kind: EgressKind::Projector,
        })
        .await;
    if let Err(err) = queued {
        tracing::warn!(error = %err, "slack egress: enqueue failed");
    }
}

/// `POST /workspaces/:wid/slack-links` — link a Slack channel to a Maidan
/// thread so the projector can bridge messages both ways. The link's
/// `channel_id`/`workspace_id` come from resolving the thread (so they can't
/// disagree with it); the caller supplies only the Slack channel id and thread.
/// `workspace:write` + access to the thread. Upserts (re-linking a Slack
/// channel replaces its link).
pub async fn link_slack_channel(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiPath(wid): ApiPath<uuid::Uuid>,
    ApiJson(body): ApiJson<LinkSlackChannel>,
) -> ApiResult<(StatusCode, Json<SlackChannelLink>)> {
    cap(&auth, WORKSPACE_WRITE)?;
    ensure_workspace(&auth, WorkspaceId(wid))?;
    let scope =
        maidan_auth::authorize_thread(state.store.as_ref(), &auth, ThreadId(body.thread_id))
            .await?;
    if scope.workspace_id != WorkspaceId(wid) {
        return Err(crate::error::ApiError::BadRequest(
            "thread is not in this workspace".into(),
        ));
    }
    let link = state
        .store
        .link_slack_channel(NewSlackChannelLink {
            slack_channel_id: body.slack_channel_id,
            workspace_id: scope.workspace_id,
            channel_id: scope.channel_id,
            thread_id: ThreadId(body.thread_id),
            member_id: auth.member_id(),
        })
        .await?;
    Ok((StatusCode::CREATED, Json(link)))
}

/// `GET /workspaces/:wid/slack-links` — the workspace's Slack channel links.
/// `workspace:read`.
pub async fn list_slack_channel_links(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiPath(wid): ApiPath<uuid::Uuid>,
) -> ApiResult<Json<Vec<SlackChannelLink>>> {
    cap(&auth, WORKSPACE_READ)?;
    ensure_workspace(&auth, WorkspaceId(wid))?;
    Ok(Json(
        state
            .store
            .list_slack_channel_links(WorkspaceId(wid))
            .await?,
    ))
}

/// `DELETE /workspaces/:wid/slack-links/:slack_channel_id` — remove a Slack
/// channel link. `workspace:write`. `404` if the link doesn't exist.
pub async fn unlink_slack_channel(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiPath((wid, slack_channel_id)): ApiPath<(uuid::Uuid, String)>,
) -> ApiResult<StatusCode> {
    cap(&auth, WORKSPACE_WRITE)?;
    ensure_workspace(&auth, WorkspaceId(wid))?;
    // The unlink is the workspace's own: another's link to the same channel is
    // not reached, nor told of.
    if state
        .store
        .unlink_slack_channel(WorkspaceId(wid), &slack_channel_id)
        .await?
    {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError::NotFound)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sign(secret: &str, ts: &str, body: &str) -> String {
        slack_signature(secret, ts, body)
    }

    #[test]
    fn valid_signature_within_the_window_verifies() {
        let sig = sign("shhh", "1000", "body=1");
        assert!(verify_slack_signature("shhh", "1000", "body=1", &sig, 1010));
    }

    #[test]
    fn a_tampered_body_or_wrong_secret_fails() {
        let sig = sign("shhh", "1000", "body=1");
        assert!(!verify_slack_signature(
            "shhh", "1000", "body=2", &sig, 1010
        ));
        assert!(!verify_slack_signature(
            "other", "1000", "body=1", &sig, 1010
        ));
    }

    #[test]
    fn a_stale_timestamp_is_rejected() {
        let sig = sign("shhh", "1000", "body=1");
        assert!(!verify_slack_signature(
            "shhh",
            "1000",
            "body=1",
            &sig,
            1000 + 400
        ));
    }

    #[test]
    fn a_non_numeric_timestamp_is_rejected() {
        assert!(!verify_slack_signature(
            "shhh",
            "nope",
            "body=1",
            "v0=deadbeef",
            1000
        ));
    }

    #[test]
    fn credential_and_destination_errors_are_misconfigurations() {
        for code in [
            "invalid_auth",
            "token_revoked",
            "missing_scope",
            "channel_not_found",
            "not_in_channel",
            "is_archived",
        ] {
            assert!(
                SlackError::Api(code.into()).is_misconfiguration(),
                "{code} should disable the link"
            );
        }
    }

    #[test]
    fn transient_errors_are_not_misconfigurations() {
        // A rate limit or a Slack outage must keep retrying — disabling the link
        // over one would take an operator's re-link to undo.
        for code in ["ratelimited", "fatal_error", "service_unavailable"] {
            assert!(
                !SlackError::Api(code.into()).is_misconfiguration(),
                "{code} should be retried"
            );
        }
        assert!(!SlackError::Http("connection reset".into()).is_misconfiguration());
        // An error Slack adds later is retried, not treated as fatal.
        assert!(!SlackError::Api("some_new_code".into()).is_misconfiguration());
    }

    #[test]
    fn debug_formatting_hides_the_signing_secret_and_bot_token() {
        let config = SlackConfig {
            signing_secret: "slack-signing-S3cr3t".into(),
            bot_token: Some("bot-token-S3cr3t".into()),
        };
        let shown = format!("{config:?}");
        assert!(
            !shown.contains("slack-signing-S3cr3t") && !shown.contains("bot-token-S3cr3t"),
            "{shown}"
        );
    }
}
