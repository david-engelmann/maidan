//! Thread creation, listing, assignment, dependency, and result tool handlers.

use std::sync::Arc;

use chrono::Utc;
use futures::StreamExt;
use maidan_auth::AuthContext;
use maidan_router::resolve_thread_context;
use maidan_store::Store;
use maidan_types::*;
use serde::Deserialize;
use serde_json::{json, Value};

use super::content_json;
use crate::error::McpError;

/// `wait_for_ready` long-poll window default + ceiling, mirroring
/// `wait_for_mention`.
const DEFAULT_WAIT_MS: i64 = 30_000;
const MAX_WAIT_MS: i64 = 300_000;
/// Page size for the lookback replay over the durable event log.
const LOOKBACK_BATCH: i64 = 256;

/// Replay the durable event log for the earliest event of one of `kinds` with
/// `log_id > since`, optionally pinned to `channel_id` and/or `thread_id`, in
/// `workspace_id`. With `visible`, an event the caller may not read is skipped
/// (not revealed), by the rule the live streams apply. Returns the event's
/// `log_id` and the deserialized `Event`, or `None` if the log has no such
/// event. Filters on the `StoredEvent` columns before deserializing.
pub(super) async fn lookback_event(
    store: &dyn Store,
    workspace_id: WorkspaceId,
    kinds: &std::collections::HashSet<EventKind>,
    channel_id: Option<ChannelId>,
    thread_id: Option<ThreadId>,
    since: i64,
    mut visible: Option<&mut maidan_auth::EventVisibility<'_>>,
) -> Result<Option<(i64, Event)>, McpError> {
    let mut after = since;
    loop {
        let batch = store
            .list_events_after(workspace_id, after, LOOKBACK_BATCH)
            .await?;
        let drained = (batch.len() as i64) < LOOKBACK_BATCH;
        for stored in &batch {
            after = stored.id;
            if !kinds.contains(&stored.kind) {
                continue;
            }
            if channel_id.is_some_and(|cid| stored.channel_id != Some(cid)) {
                continue;
            }
            if thread_id.is_some_and(|tid| stored.thread_id != Some(tid)) {
                continue;
            }
            if let Some(visible) = visible.as_deref_mut()
                && !visible.allows(stored).await?
            {
                continue;
            }
            let event: Event = stored
                .opened_event()
                .map_err(|e| McpError::Internal(e.to_string()))?;
            return Ok(Some((stored.id, event)));
        }
        if drained {
            return Ok(None);
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListThreadsArgs {
    channel_id: uuid::Uuid,
    /// Max threads to return (default 100, clamped 1..=500).
    #[serde(default)]
    limit: Option<i64>,
    /// Exclusive keyset cursor: the prior page's last thread id.
    #[serde(default)]
    cursor: Option<uuid::Uuid>,
    /// "oldest" (default) or "newest": the direction of the keyset walk.
    #[serde(default)]
    order: Option<String>,
    /// Only threads created at or after this RFC 3339 instant.
    #[serde(default)]
    since: Option<String>,
    /// Only threads whose stored result carries this `result_kind`.
    #[serde(default)]
    result_kind: Option<String>,
    /// Only threads whose declared status is this one.
    #[serde(default)]
    status: Option<String>,
}

pub(super) async fn list_threads(store: &Arc<dyn Store>, args: &Value) -> Result<Value, McpError> {
    let a: ListThreadsArgs = crate::tools::parse_args(args)?;
    // Keyset-paginated (was unbounded). Default 100, clamp 1..=500.
    let limit = a.limit.unwrap_or(100).clamp(1, 500);
    let after = a.cursor.map(ThreadId);
    let newest_first = match a.order.as_deref() {
        None | Some("oldest") => false,
        Some("newest") => true,
        Some(other) => {
            return Err(McpError::InvalidParams(format!(
                "order must be \"oldest\" or \"newest\", not {other:?}"
            )));
        }
    };
    let since = a
        .since
        .as_deref()
        .map(|raw| {
            chrono::DateTime::parse_from_rfc3339(raw)
                .map(|d| d.with_timezone(&chrono::Utc))
                .map_err(|_| {
                    McpError::InvalidParams(format!("since {raw:?} is not an RFC 3339 instant"))
                })
        })
        .transpose()?;
    let status = a
        .status
        .as_deref()
        .map(|raw| {
            maidan_types::DeclaredStatus::parse(raw).ok_or_else(|| {
                McpError::InvalidParams(format!("status {raw:?} is not a declared status"))
            })
        })
        .transpose()?;
    let threads = store
        .page_threads_for_channel(
            ChannelId(a.channel_id),
            maidan_store::store::ThreadPageQuery {
                after,
                limit,
                newest_first,
                since,
                result_kind: a.result_kind,
                status,
            },
        )
        .await?;
    Ok(content_json(&threads))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FindThreadsArgs {
    /// Omitted, the caller's own workspace; never every workspace.
    #[serde(default)]
    workspace_id: Option<uuid::Uuid>,
    /// Attribute equality filters by field name: kind, engine,
    /// threat_model, size, linear_issue, repo, tier, lane and review_family.
    /// Values are the fields' wire forms (`"unattended"`, `"A"`, `"true"`).
    #[serde(default)]
    attr: Option<std::collections::BTreeMap<String, Value>>,
    /// Reference filters by relation wire name (`twin_of`, `duplicates`,
    /// `supersedes`, ...): keeps the threads holding that reference to the
    /// given thread id.
    #[serde(default, rename = "ref")]
    references: Option<std::collections::BTreeMap<String, String>>,
    /// Only threads routed to this engine; shorthand for `attr.engine`.
    #[serde(default)]
    engine: Option<String>,
    /// Only threads carrying this review tier; shorthand for `attr.tier`.
    #[serde(default)]
    tier: Option<String>,
    /// Only threads in this service lane; shorthand for `attr.lane`.
    #[serde(default)]
    lane: Option<String>,
    /// Max threads to return (default 100, clamped 1..=500).
    #[serde(default)]
    limit: Option<i64>,
    /// Exclusive keyset cursor: the prior page's last thread id.
    #[serde(default)]
    cursor: Option<uuid::Uuid>,
    /// "oldest" (default) or "newest": the direction of the keyset walk.
    #[serde(default)]
    order: Option<String>,
}

/// Find a workspace's threads by their task attributes. The twin of
/// `GET /workspaces/{id}/threads`: the workspace is the caller's own (a
/// foreign `workspace_id` is refused, an omitted one never widens the
/// search), and only threads the caller may read come back, carrying
/// their attributes.
pub(super) async fn find_threads(
    store: &Arc<dyn Store>,
    auth: &AuthContext,
    args: &Value,
) -> Result<Value, McpError> {
    let a: FindThreadsArgs = crate::tools::parse_args(args)?;
    let workspace_id = a.workspace_id.map_or(auth.workspace_id(), WorkspaceId);
    auth.ensure_workspace(workspace_id)?;
    // The bare shorthands feed the same filter as their `attr` spellings;
    // the `attr` pairs come later, so on a repeat the `attr` value wins.
    let mut pairs: Vec<(String, String)> = Vec::new();
    for (key, value) in [("engine", a.engine), ("tier", a.tier), ("lane", a.lane)] {
        if let Some(value) = value {
            pairs.push((key.to_string(), value));
        }
    }
    if let Some(attr) = a.attr {
        for (key, value) in attr {
            let value = match value {
                Value::String(s) => s,
                Value::Bool(b) => b.to_string(),
                other => {
                    return Err(McpError::InvalidParams(format!(
                        "attr.{key} must be a string, not {other}"
                    )));
                }
            };
            pairs.push((key, value));
        }
    }
    for (relation, dst) in a.references.unwrap_or_default() {
        pairs.push((format!("ref.{relation}"), dst));
    }
    let filter = maidan_store::store::ThreadAttributeFilter::from_pairs(pairs)
        .map_err(McpError::InvalidParams)?;
    let limit = a.limit.unwrap_or(100).clamp(1, 500);
    let newest_first = match a.order.as_deref() {
        None | Some("oldest") => false,
        Some("newest") => true,
        Some(other) => {
            return Err(McpError::InvalidParams(format!(
                "order must be \"oldest\" or \"newest\", not {other:?}"
            )));
        }
    };
    let threads = store
        .find_threads_for_workspace(
            workspace_id,
            maidan_store::store::WorkspaceThreadSearch {
                filter,
                after: a.cursor.map(ThreadId),
                limit,
                newest_first,
                reader_id: auth.member_id(),
            },
        )
        .await?;
    Ok(content_json(&threads))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateThreadArgs {
    channel_id: uuid::Uuid,
    #[serde(default)]
    title: Option<String>,
    /// What the task asks for, in the creator's words, as `POST
    /// /channels/:cid/threads` takes it.
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    parent_thread_id: Option<uuid::Uuid>,
    /// Stored with the thread, so the claim queue never sees it without one.
    #[serde(default)]
    footprint: Option<maidan_types::Footprint>,
    /// The task's attributes, stored with the thread: its kind, the engine
    /// it is routed to, and whether it needs a threat model.
    #[serde(default)]
    attributes: Option<maidan_types::TaskAttributes>,
    /// Dispatch priority, stored with the thread.
    #[serde(default)]
    priority: Option<i64>,
    /// A thread this one replaces, closed as `superseded` by it in the same
    /// transaction.
    #[serde(default)]
    supersedes: Option<uuid::Uuid>,
}

/// The refusal for a thread write the store turned down because another open
/// thread holds a value the workspace keeps unique, naming that thread only
/// when the caller may read it, as the REST 409 does. Any other error
/// converts as usual.
pub(super) async fn disclose_holder(
    store: &dyn Store,
    auth: &AuthContext,
    err: maidan_store::StoreError,
) -> McpError {
    let maidan_store::StoreError::AttributeHeld { held, holder } = &err else {
        return err.into();
    };
    let holder = *holder;
    let key_set = held.iter().map(|(key, _)| *key).collect();
    let readable = matches!(
        maidan_auth::can_access_thread(store, auth, holder).await,
        Ok(true)
    );
    McpError::AttributeHeld {
        message: err.to_string(),
        key_set,
        holder: readable.then_some(holder),
    }
}

/// Create a thread. `workspace:write` plus channel access, same as
/// `POST /channels/:cid/threads`. The store enforces parent placement and the
/// spawn budget; a refused spawn is recorded as `ThreadSpawnDenied`.
pub(super) async fn create_thread(
    server: &crate::server::McpServer,
    auth: &AuthContext,
    args: &Value,
) -> Result<Value, McpError> {
    let a: CreateThreadArgs = crate::tools::parse_args(args)?;
    let actor = Some(auth.member_id());
    let footprint = a
        .footprint
        .map(|footprint| {
            footprint
                .validated()
                .map_err(|e| McpError::InvalidParams(format!("footprint: {e}")))
        })
        .transpose()?;
    let attributes = a
        .attributes
        .map(|attributes| {
            attributes
                .validated()
                .map_err(|e| McpError::InvalidParams(format!("attributes: {e}")))
        })
        .transpose()?;
    let new = NewThread {
        channel_id: ChannelId(a.channel_id),
        parent_thread_id: a.parent_thread_id.map(ThreadId),
        title: a.title,
        description: a.description.filter(|d| !d.trim().is_empty()),
        created_by: Some(auth.member_id()),
    };
    let (created, superseded) = match a.supersedes.map(ThreadId) {
        None => (
            server
                .store
                .create_thread_with_footprint(new, footprint, attributes.clone(), a.priority)
                .await,
            None,
        ),
        Some(old) => {
            let channel = server.store.get_channel(ChannelId(a.channel_id)).await?;
            let supersede = supersede_for(server, auth, channel.workspace_id, old).await?;
            match server
                .store
                .create_thread_superseding(
                    new,
                    footprint,
                    attributes.clone(),
                    a.priority,
                    supersede,
                )
                .await
            {
                Ok(done) => (
                    Ok((done.thread, done.created)),
                    Some((channel.workspace_id, old, done.events)),
                ),
                Err(err) => (Err(err), None),
            }
        }
    };
    let created = match created {
        Err(err @ maidan_store::StoreError::AttributeHeld { .. }) => {
            return Err(disclose_holder(server.store.as_ref(), auth, err).await);
        }
        created => created,
    };
    let (mut thread, stored) = super::message::observe_spawn_denial(server, actor, created).await?;
    // With no engine given, the workspace's default engine may have routed
    // the thread, so the attributes it reads with are read back.
    thread.attributes = Some(match attributes {
        Some(given) if given.engine.is_some() => given,
        given => match server.store.get_thread_attributes(thread.id).await {
            Ok(stored) => stored,
            Err(err) => {
                // The thread is committed: failing the call now would
                // invite a retry that makes a second one.
                tracing::warn!(error = %err, thread = %thread.id.0, "reading a new thread's attributes back failed");
                given.unwrap_or_default()
            }
        },
    });
    server.publish_stored(&stored).await;
    if let Some((workspace_id, old, events)) = superseded {
        publish_close(server, workspace_id, old, &events).await;
    }
    Ok(content_json(&thread))
}

/// Who closes `old` when a new thread supersedes it, judged as
/// `close_abandoned_thread` judges it: `thread:transition`, access to the
/// thread, and being its producer, its claim holder or a maintainer. The
/// store checks again on the locked row that it is open and in this
/// workspace.
async fn supersede_for(
    server: &crate::server::McpServer,
    auth: &AuthContext,
    workspace_id: WorkspaceId,
    old: ThreadId,
) -> Result<maidan_store::store::Supersede, McpError> {
    if !auth.has_capability(maidan_auth::capability::THREAD_TRANSITION) {
        return Err(McpError::Forbidden(
            "supersedes closes a thread, which needs thread:transition".into(),
        ));
    }
    let scope = maidan_auth::authorize_thread(server.store.as_ref(), auth, old).await?;
    if scope.workspace_id != workspace_id {
        return Err(McpError::InvalidParams(
            "supersedes is not a thread in this workspace".into(),
        ));
    }
    let maintainer = auth.has_capability(maidan_auth::capability::TOKEN_ADMIN);
    let thread = server.store.get_thread(old).await?;
    if !maintainer
        && thread.created_by != Some(auth.member_id())
        && thread.assignee_id != Some(auth.member_id())
    {
        return Err(McpError::Forbidden(
            "only the superseded thread's producer, its claim holder, or a maintainer can \
             supersede it"
                .into(),
        ));
    }
    Ok(maidan_store::store::Supersede {
        thread_id: old,
        actor_id: auth.member_id(),
        maintainer,
        audit: NewAuditEvent {
            scope: AuditScope::Workspace(workspace_id),
            actor_id: Some(auth.actor_id()),
            action: "thread.close_abandoned".into(),
            target_kind: Some("thread".into()),
            target_id: Some(old.0),
            metadata: json!({ "superseded_by_create": true }),
        },
    })
}

#[derive(Deserialize)]
struct ThreadIdArg {
    thread_id: uuid::Uuid,
}

/// A parent thread's child threads, collapsed with a message count each. Thread
/// access is enforced pre-dispatch.
pub(super) async fn list_child_threads(
    store: &Arc<dyn Store>,
    args: &Value,
) -> Result<Value, McpError> {
    let a: ThreadIdArg = crate::tools::parse_args(args)?;
    let summaries = store.child_thread_summaries(ThreadId(a.thread_id)).await?;
    Ok(content_json(&summaries))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RecentThreadsArgs {
    channel_id: uuid::Uuid,
    /// Max threads to return (default 50, clamped 1..=200).
    #[serde(default)]
    limit: Option<i64>,
}

/// A channel's threads ordered by last activity — most-recently bumped first.
/// Channel access is enforced pre-dispatch.
pub(super) async fn list_recently_active_threads(
    store: &Arc<dyn Store>,
    args: &Value,
) -> Result<Value, McpError> {
    let a: RecentThreadsArgs = crate::tools::parse_args(args)?;
    let limit = a.limit.unwrap_or(50).clamp(1, 200);
    let threads = store
        .list_recently_active_threads(ChannelId(a.channel_id), limit)
        .await?;
    Ok(content_json(&threads))
}

/// Mute a thread for the caller. The notification router then suppresses this
/// thread's notifications for the caller. Thread access is enforced
/// pre-dispatch.
pub(super) async fn mute_thread(
    store: &Arc<dyn Store>,
    auth: &AuthContext,
    args: &Value,
) -> Result<Value, McpError> {
    let a: ThreadIdArg = crate::tools::parse_args(args)?;
    store
        .mute_thread(auth.member_id(), ThreadId(a.thread_id))
        .await?;
    Ok(content_json(&json!({ "muted": true })))
}

/// Unmute a thread for the caller. `{unmuted}` is `false` when it was not
/// muted.
pub(super) async fn unmute_thread(
    store: &Arc<dyn Store>,
    auth: &AuthContext,
    args: &Value,
) -> Result<Value, McpError> {
    let a: ThreadIdArg = crate::tools::parse_args(args)?;
    let unmuted = store
        .unmute_thread(auth.member_id(), ThreadId(a.thread_id))
        .await?;
    Ok(content_json(&json!({ "unmuted": unmuted })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ToolTranscriptArgs {
    thread_id: uuid::Uuid,
    /// Max messages to scan (default 200, clamped 1..=500).
    #[serde(default)]
    limit: Option<i64>,
}

/// A thread's tool-call transcript: every `ToolUse` block across the thread's
/// messages, each correlated with its `ToolResult` by id. A token-lean
/// projection — `Text`/`Code` blocks and `body` are dropped. Channel access is
/// enforced pre-dispatch (the `thread_id` arg).
pub(super) async fn get_tool_transcript(
    store: &Arc<dyn Store>,
    args: &Value,
) -> Result<Value, McpError> {
    let a: ToolTranscriptArgs = crate::tools::parse_args(args)?;
    let thread_id = ThreadId(a.thread_id);
    let limit = a.limit.unwrap_or(200).clamp(1, 500);
    let messages = store.list_messages(thread_id, limit).await?;
    Ok(content_json(&tool_transcript(thread_id, &messages)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AssignThreadArgs {
    thread_id: uuid::Uuid,
    assignee_id: uuid::Uuid,
    /// Optional handoff note for the assignee.
    #[serde(default)]
    note: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ClaimThreadArgs {
    thread_id: uuid::Uuid,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UnassignThreadArgs {
    thread_id: uuid::Uuid,
}

pub(super) async fn assign_thread(
    server: &crate::server::McpServer,
    auth: &AuthContext,
    args: &Value,
) -> Result<Value, McpError> {
    let a: AssignThreadArgs = crate::tools::parse_args(args)?;
    let thread_id = ThreadId(a.thread_id);
    // Atomic domain-write + event: the store captures the previous assignee
    // in-tx and appends ThreadAssignmentChanged with it, so the agent-driven
    // assignment matches REST's crash-consistency (no dual-write).
    let (thread, stored) = server
        .store
        .assign_thread_with_event(thread_id, MemberId(a.assignee_id), auth.member_id(), a.note)
        .await?;
    server.publish_stored(&stored).await;
    Ok(content_json(&thread))
}

/// Whether `member` is at (or over) their workspace's WIP limit — the MCP twin
/// of `routes::at_wip_limit`. `false` when unset (unlimited).
async fn at_wip_limit(
    store: &dyn Store,
    workspace_id: WorkspaceId,
    member_id: MemberId,
) -> Result<bool, McpError> {
    match store.get_wip_limit(workspace_id).await? {
        Some(limit) => Ok(store.count_live_claims(member_id).await? >= limit),
        None => Ok(false),
    }
}

pub(super) async fn claim_thread(
    server: &crate::server::McpServer,
    auth: &AuthContext,
    args: &Value,
) -> Result<Value, McpError> {
    let a: ClaimThreadArgs = crate::tools::parse_args(args)?;
    let thread_id = ThreadId(a.thread_id);
    let member_id = auth.member_id();
    // An ended thread is refused for that before the park a cancel leaves
    // on it (the REST 409 `thread-ended` analogue, `-32013`). The store reads
    // the state again in the claim's transaction.
    let thread = server.store.get_thread(thread_id).await?;
    maidan_store::thread_liveness::refuse_ended(&thread, "a claim")?;
    // Unclaimable: a parked thread refuses an explicit claim, just as
    // `claim_next` skips it (the REST 409 analogue).
    if let Some(u) = server.store.get_thread_unclaimable(thread_id).await? {
        // A cancel parks and closes in one commit, which can land between
        // the state read above and this one: read the state again so the
        // caller is told the thread ended, not only that it is parked.
        maidan_store::thread_liveness::refuse_ended(
            &server.store.get_thread(thread_id).await?,
            "a claim",
        )?;
        return Err(McpError::InvalidParams(format!(
            "thread is parked (unclaimable): {}",
            u.reason
        )));
    }
    // Explicit block: refuse, matching REST 409.
    if let Some(b) = server.store.get_thread_block(thread_id).await? {
        return Err(McpError::InvalidParams(format!(
            "thread is blocked ({})",
            b.reason.as_str()
        )));
    }
    // WIP limit: refuse a NEW claim past the cap (the REST 409 analogue); a
    // re-claim of a thread the member already holds is exempt.
    if thread.assignee_id != Some(member_id) {
        let channel = server.store.get_channel(thread.channel_id).await?;
        if at_wip_limit(server.store.as_ref(), channel.workspace_id, member_id).await? {
            return Err(McpError::InvalidParams(
                "member is at the workspace WIP limit; release or finish a claim first".into(),
            ));
        }
    }
    // Atomic: the event is appended in the claim's tx and returned only when
    // the CAS actually claimed.
    let (mut result, stored) = server
        .store
        .claim_thread_with_event(thread_id, member_id)
        .await?;
    if let Some(stored) = stored {
        server.publish_stored(&stored).await;
    }
    crate::claim_lease::attach_handover(server.store.as_ref(), &mut result.thread).await;
    Ok(content_json(&result))
}

pub(super) async fn unassign_thread(
    server: &crate::server::McpServer,
    auth: &AuthContext,
    args: &Value,
) -> Result<Value, McpError> {
    let a: UnassignThreadArgs = crate::tools::parse_args(args)?;
    let thread_id = ThreadId(a.thread_id);
    // Atomic: the store captures the previous assignee in-tx and appends
    // ThreadAssignmentChanged with it.
    let (thread, stored) = server
        .store
        .unassign_thread_with_event(thread_id, auth.member_id())
        .await?;
    server.publish_stored(&stored).await;
    Ok(content_json(&thread))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TransitionThreadArgs {
    thread_id: uuid::Uuid,
    action: String,
}

/// A refused close is a message on the thread, in the server's own words, so
/// the board can show it. Best-effort: failing to record it does not change
/// the refusal the caller already received.
async fn record_close_refusal(
    server: &crate::server::McpServer,
    member_id: MemberId,
    thread_id: ThreadId,
    err: &maidan_store::StoreError,
) {
    let maidan_store::StoreError::Conflict(reason) = err else {
        return;
    };
    if !reason.contains("review requirement not met") && !reason.contains("refutes") {
        return;
    }
    let posted = server
        .store
        .post_message_with_event(
            NewMessage {
                thread_id,
                author_id: member_id,
                body: reason.clone(),
                metadata: json!({ "notice": "transition_refused", "action": "close" }),
                content: None,
            },
            None,
        )
        .await;
    match posted {
        Ok((message, stored)) => {
            server.publish_stored(&stored).await;
            // The tool is about to return the refusal, so the success path
            // that notifies resource subscribers will not run. The notice is
            // still a message on the thread.
            let updates =
                crate::resource_updates::uris_for_message(server.store.as_ref(), message.id).await;
            server.publish_resource_uris(updates).await;
        }
        Err(note_err) => {
            tracing::warn!(error = %note_err, %thread_id, "close refusal was not recorded on the thread");
        }
    }
}

/// Advance a thread's FSM state. Same store path:
/// `transition_thread_with_event` (SoD, close-gate, required reviewers, and the
/// critical composition all live in `transition_in_tx`). Unknown actions and
/// gate refusals are `InvalidParams`. Thread access is enforced pre-dispatch.
pub(super) async fn transition_thread(
    server: &crate::server::McpServer,
    auth: &AuthContext,
    args: &Value,
) -> Result<Value, McpError> {
    let a: TransitionThreadArgs = crate::tools::parse_args(args)?;
    let action = maidan_fsm::ThreadAction::parse(&a.action).ok_or_else(|| {
        McpError::InvalidParams(format!(
            "unknown action {:?}; expected start_review, close, or archive (to send \
             work back, submit a review with decision request_changes)",
            a.action
        ))
    })?;
    let thread_id = ThreadId(a.thread_id);
    let (result, stored) = match server
        .store
        .transition_thread_with_event(thread_id, auth.member_id(), action)
        .await
    {
        Ok(pair) => pair,
        Err(err) => {
            // The caller already gets the refusal. Record the same sentence on
            // the thread so someone watching the board can see it.
            if action == maidan_fsm::ThreadAction::Close {
                record_close_refusal(server, auth.member_id(), thread_id, &err).await;
            }
            return Err(err.into());
        }
    };
    for event in &stored {
        server.publish_stored(event).await;
    }
    // Entering a terminal state can unblock dependents. Same derived
    // `ThreadReady` emit as REST — best-effort, never undoes the committed
    // transition.
    if !result.from_state.is_terminal() && result.to_state.is_terminal() {
        match server.store.newly_ready_dependents(thread_id).await {
            Ok(ready) => {
                if !ready.is_empty() {
                    match server.store.get_channel(result.thread.channel_id).await {
                        Ok(channel) => {
                            for dep in ready {
                                server
                                    .publish_event(Event::ThreadReady {
                                        occurred_at: Utc::now(),
                                        workspace_id: channel.workspace_id,
                                        channel_id: dep.channel_id,
                                        thread_id: dep.id,
                                        thread: dep,
                                    })
                                    .await;
                            }
                        }
                        Err(err) => {
                            tracing::warn!(
                                error = %err,
                                "thread_ready: get_channel failed"
                            );
                        }
                    }
                }
            }
            Err(err) => {
                tracing::warn!(error = %err, "thread_ready: newly_ready_dependents failed");
            }
        }
    }
    Ok(content_json(&result.thread))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CloseAbandonedArgs {
    thread_id: uuid::Uuid,
    reason: CloseReason,
    #[serde(default)]
    duplicate_of: Option<uuid::Uuid>,
}

/// MCP twin of `POST /threads/{id}/close-abandoned`: same authority (the
/// producer, the claim holder, or a maintainer), same gates, same audit row.
pub(super) async fn close_abandoned_thread(
    server: &crate::server::McpServer,
    auth: &AuthContext,
    args: &Value,
) -> Result<Value, McpError> {
    let a: CloseAbandonedArgs = crate::tools::parse_args(args)?;
    let thread_id = ThreadId(a.thread_id);
    let maintainer = auth.has_capability(maidan_auth::capability::TOKEN_ADMIN);
    let thread = server.store.get_thread(thread_id).await?;
    if !maintainer
        && thread.created_by != Some(auth.member_id())
        && thread.assignee_id != Some(auth.member_id())
    {
        return Err(McpError::Forbidden(
            "only the thread's producer, its claim holder, or a maintainer can close it as \
             abandoned"
                .into(),
        ));
    }
    let channel = server.store.get_channel(thread.channel_id).await?;
    let close = CloseAbandoned {
        reason: a.reason,
        duplicate_of: a.duplicate_of.map(ThreadId),
    };
    let audit = NewAuditEvent {
        scope: AuditScope::Workspace(channel.workspace_id),
        actor_id: Some(auth.actor_id()),
        action: "thread.close_abandoned".into(),
        target_kind: Some("thread".into()),
        target_id: Some(thread_id.0),
        metadata: json!({}),
    };
    let (result, stored) = server
        .store
        .close_abandoned_thread(thread_id, auth.member_id(), maintainer, &close, audit)
        .await?;
    publish_close(server, channel.workspace_id, thread_id, &stored).await;
    Ok(content_json(&result.thread))
}

/// Publish what closing `thread_id` without landing logged, and what it
/// unblocked: shared by `close_abandoned_thread` and a create that
/// supersedes a thread.
async fn publish_close(
    server: &crate::server::McpServer,
    workspace_id: WorkspaceId,
    thread_id: ThreadId,
    stored: &[StoredEvent],
) {
    for event in stored {
        server.publish_stored(event).await;
    }
    // A resource subscriber hears about the close as it does after a cancel.
    let uris =
        crate::resource_updates::uris_for_thread_transition(server.store.as_ref(), thread_id).await;
    server.publish_resource_uris(uris).await;
    match server.store.newly_ready_dependents(thread_id).await {
        Ok(ready) => {
            for dep in ready {
                server
                    .publish_event(Event::ThreadReady {
                        occurred_at: Utc::now(),
                        workspace_id,
                        channel_id: dep.channel_id,
                        thread_id: dep.id,
                        thread: dep,
                    })
                    .await;
            }
        }
        Err(err) => {
            tracing::warn!(error = %err, "thread_ready: newly_ready_dependents failed");
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetWaitArgs {
    thread_id: uuid::Uuid,
    wait_until: chrono::DateTime<chrono::Utc>,
    #[serde(default)]
    on_timeout: Option<EscalationPolicy>,
    #[serde(default)]
    reason: Option<String>,
}

/// Set (upsert) a wait timer on a thread: it is waiting until `wait_until`, and
/// on timeout the sweeper escalates via `on_timeout` (default `notify`) — never
/// a decision. `thread:transition`; thread access enforced.
pub(super) async fn set_wait(
    store: &Arc<dyn Store>,
    auth: &AuthContext,
    args: &Value,
) -> Result<Value, McpError> {
    let a: SetWaitArgs = crate::tools::parse_args(args)?;
    let reason = a.reason.as_deref().map(str::trim).filter(|r| !r.is_empty());
    let wait = store
        .set_thread_wait(
            ThreadId(a.thread_id),
            a.wait_until,
            a.on_timeout.unwrap_or_default(),
            reason,
            auth.member_id(),
        )
        .await?;
    Ok(content_json(&wait))
}

/// Cancel a thread's wait — the awaited thing happened. `{cancelled}` is
/// `false` when no wait was set. `thread:transition`; thread access enforced.
pub(super) async fn cancel_wait(store: &Arc<dyn Store>, args: &Value) -> Result<Value, McpError> {
    let a: ThreadIdArg = crate::tools::parse_args(args)?;
    let cancelled = store.cancel_thread_wait(ThreadId(a.thread_id)).await?;
    Ok(content_json(&json!({ "cancelled": cancelled })))
}

/// The thread's wait, or null. `workspace:read`; thread access enforced.
pub(super) async fn get_wait(store: &Arc<dyn Store>, args: &Value) -> Result<Value, McpError> {
    let a: ThreadIdArg = crate::tools::parse_args(args)?;
    let wait = store.get_thread_wait(ThreadId(a.thread_id)).await?;
    Ok(content_json(&wait))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetPriorityArgs {
    thread_id: uuid::Uuid,
    priority: i64,
}

/// Set (upsert) a thread's dispatch priority. Higher = more urgent;
/// `claim_next` orders by an effective rank that ages this priority up the
/// longer a thread waits, so priority jumps the queue without starving
/// long-waiting tasks. `thread:transition`; thread access enforced.
pub(super) async fn set_priority(
    store: &Arc<dyn Store>,
    auth: &AuthContext,
    args: &Value,
) -> Result<Value, McpError> {
    let a: SetPriorityArgs = crate::tools::parse_args(args)?;
    let priority = store
        .set_thread_priority(ThreadId(a.thread_id), a.priority, auth.member_id())
        .await?;
    Ok(content_json(&priority))
}

/// The thread's dispatch-priority record, or null (= the default priority 0).
/// `workspace:read`; thread access enforced.
pub(super) async fn get_priority(store: &Arc<dyn Store>, args: &Value) -> Result<Value, McpError> {
    let a: ThreadIdArg = crate::tools::parse_args(args)?;
    let priority = store.get_thread_priority(ThreadId(a.thread_id)).await?;
    Ok(content_json(&priority))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MarkUnclaimableArgs {
    thread_id: uuid::Uuid,
    reason: String,
}

/// Park a thread from dispatch: `claim_next` skips it and an explicit `claim`
/// is refused, until cleared. `thread:transition`; thread access is enforced
/// pre-dispatch. Empty reason → InvalidParams.
pub(super) async fn mark_unclaimable(
    store: &Arc<dyn Store>,
    auth: &AuthContext,
    args: &Value,
) -> Result<Value, McpError> {
    let a: MarkUnclaimableArgs = crate::tools::parse_args(args)?;
    let reason = a.reason.trim();
    if reason.is_empty() {
        return Err(McpError::InvalidParams("reason must not be empty".into()));
    }
    let marked = store
        .mark_thread_unclaimable(ThreadId(a.thread_id), reason, auth.member_id())
        .await?;
    Ok(content_json(&marked))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CancelThreadArgs {
    thread_id: uuid::Uuid,
    reason: String,
}

/// Cancel a task: close it without its work being done, park it from dispatch
/// and end any live claim, the same store cancel as `POST /threads/{id}/cancel`.
/// `workspace:write` to call; without `thread:transition` as well only the
/// thread's creator may. Thread access is enforced pre-dispatch.
pub(super) async fn cancel_thread(
    server: &crate::server::McpServer,
    auth: &AuthContext,
    args: &Value,
) -> Result<Value, McpError> {
    let a: CancelThreadArgs = crate::tools::parse_args(args)?;
    let reason = validated_cancel_reason(&a.reason).map_err(McpError::InvalidParams)?;
    let authority = if auth.has_capability(maidan_auth::capability::THREAD_TRANSITION) {
        CancelAuthority::Transition
    } else {
        CancelAuthority::Creator
    };
    let thread_id = ThreadId(a.thread_id);
    match server
        .store
        .cancel_thread(thread_id, auth.member_id(), reason, authority)
        .await?
    {
        CancelOutcome::Cancelled { cancelled, events } => {
            for stored in &events {
                server.publish_stored(stored).await;
            }
            let uris = crate::resource_updates::uris_for_thread_transition(
                server.store.as_ref(),
                thread_id,
            )
            .await;
            server.publish_resource_uris(uris).await;
            Ok(content_json(&cancelled))
        }
        CancelOutcome::AlreadyCancelled(cancelled) => Ok(content_json(&cancelled)),
        CancelOutcome::NotCreator => Err(McpError::Forbidden(
            "only the member that created this thread may cancel it without thread:transition"
                .into(),
        )),
        CancelOutcome::AlreadyFinished(finished) => Err(McpError::InvalidParams(format!(
            "thread is already {}; there is nothing to cancel",
            finished.as_str()
        ))),
    }
}

/// Un-park a thread — it becomes claimable again. `{cleared}` is `false` when
/// it was not parked. `thread:transition`; thread access enforced.
pub(super) async fn mark_claimable(
    store: &Arc<dyn Store>,
    args: &Value,
) -> Result<Value, McpError> {
    let a: ThreadIdArg = crate::tools::parse_args(args)?;
    let cleared = store.mark_thread_claimable(ThreadId(a.thread_id)).await?;
    Ok(content_json(&json!({ "cleared": cleared })))
}

#[derive(Deserialize)]
struct ChannelIdArg {
    channel_id: uuid::Uuid,
}

/// The parked (unclaimable) threads in a channel, newest first.
/// `workspace:read`; channel access enforced pre-dispatch.
pub(super) async fn list_unclaimable(
    store: &Arc<dyn Store>,
    args: &Value,
) -> Result<Value, McpError> {
    let a: ChannelIdArg = crate::tools::parse_args(args)?;
    let parked = store
        .list_unclaimable_threads(ChannelId(a.channel_id))
        .await?;
    Ok(content_json(&parked))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetThreadBlockArgs {
    thread_id: uuid::Uuid,
    reason: BlockedReason,
    #[serde(default)]
    note: Option<String>,
}

/// Set (upsert) an explicit dispatch block. `claim_next` skips the thread and
/// an explicit `claim` is refused, until cleared. `reason` is the closed enum.
/// `note` is a human-readable explanation, shown to whoever must unblock it.
/// `thread:transition`; thread access enforced pre-dispatch.
pub(super) async fn set_thread_block(
    store: &Arc<dyn Store>,
    auth: &AuthContext,
    args: &Value,
) -> Result<Value, McpError> {
    let a: SetThreadBlockArgs = crate::tools::parse_args(args)?;
    let (block, _event) = store
        .set_thread_block(ThreadId(a.thread_id), a.reason, auth.member_id(), a.note)
        .await?;
    Ok(content_json(&block))
}

/// The thread's explicit block, or null. `workspace:read`; thread access
/// enforced.
pub(super) async fn get_thread_block(
    store: &Arc<dyn Store>,
    args: &Value,
) -> Result<Value, McpError> {
    let a: ThreadIdArg = crate::tools::parse_args(args)?;
    let block = store.get_thread_block(ThreadId(a.thread_id)).await?;
    Ok(content_json(&block))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DeclareStatusArgs {
    thread_id: uuid::Uuid,
    status: DeclaredStatus,
    note: String,
    #[serde(default)]
    question: Option<maidan_types::QuestionAsk>,
    #[serde(default)]
    answer_received: Option<maidan_types::QuestionId>,
}

/// Declare the agent's self-reported status on a thread: `working`,
/// `needs_input`, `needs_review`, `blocked`, or `done`, with a one-sentence
/// note. By the claim holder or owner; `stalled` is refused (system-computed
/// only). Supersedes any prior declaration. Appends `StatusDeclared`.
/// `needs_input` may carry a question with options, and any other status the
/// confirmation of its answer. `thread:transition`; thread access enforced
/// pre-dispatch.
pub(super) async fn declare_status(
    server: &crate::server::McpServer,
    auth: &AuthContext,
    args: &Value,
) -> Result<Value, McpError> {
    let a: DeclareStatusArgs = crate::tools::parse_args(args)?;
    // `stalled` is system-computed only; DeclaredStatus::parse refuses it,
    // and the type has no Stalled variant, so this is enforced by construction.
    // Validate the note is one sentence (non-empty, no newlines).
    let note = maidan_types::status_note(&a.note).map_err(McpError::InvalidParams)?;
    let step = maidan_types::QuestionStep::read(a.status, a.question, a.answer_received)
        .map_err(McpError::InvalidParams)?;
    let (declared, stored) = server
        .store
        .declare_thread_status_with(
            ThreadId(a.thread_id),
            a.status,
            note,
            auth.member_id(),
            step,
        )
        .await?;
    server.publish_stored(&stored).await;
    Ok(content_json(&declared))
}

/// How many writes the thread's content has seen. Twin of
/// `GET /threads/{id}/version`. `workspace:read`; thread access enforced.
pub(super) async fn get_thread_version(
    store: &Arc<dyn Store>,
    args: &Value,
) -> Result<Value, McpError> {
    let a: ThreadIdArg = crate::tools::parse_args(args)?;
    let thread_id = ThreadId(a.thread_id);
    let version = store.thread_version(thread_id).await?;
    Ok(content_json(&ThreadVersion { thread_id, version }))
}

/// What the thread's current review was handed, or null before any review.
/// Twin of `GET /threads/{id}/review-packet`. `workspace:read`; thread access
/// enforced.
pub(super) async fn get_review_packet(
    store: &Arc<dyn Store>,
    args: &Value,
) -> Result<Value, McpError> {
    let a: ThreadIdArg = crate::tools::parse_args(args)?;
    let packet = store.latest_review_packet(ThreadId(a.thread_id)).await?;
    Ok(content_json(&packet))
}

/// The artifacts linked to a thread. Twin of `GET /threads/{id}/artifacts`.
/// `workspace:read`; thread access enforced.
pub(super) async fn list_thread_artifacts(
    store: &Arc<dyn Store>,
    args: &Value,
) -> Result<Value, McpError> {
    let a: ThreadIdArg = crate::tools::parse_args(args)?;
    let links = store.list_thread_artifacts(ThreadId(a.thread_id)).await?;
    Ok(content_json(&links))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ThreadArtifactArgs {
    thread_id: uuid::Uuid,
    #[serde(deserialize_with = "super::artifact::sha256_hex")]
    sha256: String,
}

/// Link an artifact the thread's workspace holds to the thread. Twin of
/// `PUT /threads/{id}/artifacts/{sha256}`. `workspace:write`; thread access
/// enforced.
pub(super) async fn link_thread_artifact(
    store: &Arc<dyn Store>,
    auth: &AuthContext,
    args: &Value,
) -> Result<Value, McpError> {
    let a: ThreadArtifactArgs = crate::tools::parse_args(args)?;
    let (link, _new) = store
        .link_thread_artifact(ThreadId(a.thread_id), &a.sha256, auth.member_id())
        .await?;
    Ok(content_json(&link))
}

/// Unlink an artifact from a thread; `{removed}` is false when it was not
/// linked. Twin of `DELETE /threads/{id}/artifacts/{sha256}`.
/// `workspace:write`; thread access enforced.
pub(super) async fn unlink_thread_artifact(
    store: &Arc<dyn Store>,
    args: &Value,
) -> Result<Value, McpError> {
    let a: ThreadArtifactArgs = crate::tools::parse_args(args)?;
    let removed = store
        .unlink_thread_artifact(ThreadId(a.thread_id), &a.sha256)
        .await?;
    Ok(content_json(&json!({ "removed": removed })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AddEvidenceRecordArgs {
    thread_id: uuid::Uuid,
    kind: EvidenceRecordKind,
    source: String,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    sha256: Option<String>,
    #[serde(default)]
    note: Option<String>,
}

/// Record a piece of evidence on a thread: a test run, a CI run, a diff, a
/// review verdict, a screenshot by URL, or a note. Twin of
/// `POST /threads/{id}/evidence-records`. `workspace:write`; thread access
/// enforced. Appends and publishes `evidence_added`; the thread version does
/// not move.
pub(super) async fn add_evidence_record(
    server: &crate::server::McpServer,
    auth: &AuthContext,
    args: &Value,
) -> Result<Value, McpError> {
    let a: AddEvidenceRecordArgs = crate::tools::parse_args(args)?;
    let new = NewEvidenceRecord {
        kind: a.kind,
        source: a.source,
        url: a.url,
        sha256: a.sha256,
        note: a.note,
    }
    .normalized()
    .map_err(McpError::InvalidParams)?;
    let (record, stored) = server
        .store
        .add_evidence_record_with_event(ThreadId(a.thread_id), &new, auth.member_id())
        .await?;
    server.publish_stored(&stored).await;
    Ok(content_json(&record))
}

/// A thread's evidence records, oldest first. Twin of
/// `GET /threads/{id}/evidence-records`. `workspace:read`; thread access
/// enforced.
pub(super) async fn list_evidence_records(
    store: &Arc<dyn Store>,
    args: &Value,
) -> Result<Value, McpError> {
    let a: ThreadIdArg = crate::tools::parse_args(args)?;
    let records = store.list_evidence_records(ThreadId(a.thread_id)).await?;
    Ok(content_json(&records))
}

/// The thread's active status declaration, or null. `workspace:read`; thread
/// access enforced.
pub(super) async fn get_thread_status(
    store: &Arc<dyn Store>,
    args: &Value,
) -> Result<Value, McpError> {
    let a: ThreadIdArg = crate::tools::parse_args(args)?;
    let status = store.get_thread_status(ThreadId(a.thread_id)).await?;
    Ok(content_json(&status))
}

/// Clear an explicit dispatch block and emit `BlockedResolved`. `{cleared}` is
/// `false` when it was not blocked. `thread:transition`.
pub(super) async fn clear_thread_block(
    server: &crate::server::McpServer,
    auth: &AuthContext,
    args: &Value,
) -> Result<Value, McpError> {
    let a: ThreadIdArg = crate::tools::parse_args(args)?;
    let (cleared, stored) = server
        .store
        .clear_thread_block_with_event(ThreadId(a.thread_id), auth.member_id())
        .await?;
    if let Some(stored) = stored {
        server.publish_stored(&stored).await;
    }
    Ok(content_json(&json!({ "cleared": cleared.is_some() })))
}

/// Explicitly blocked threads in a channel, newest first. `workspace:read`;
/// channel access enforced pre-dispatch.
pub(super) async fn list_blocked_threads(
    store: &Arc<dyn Store>,
    args: &Value,
) -> Result<Value, McpError> {
    let a: ChannelIdArg = crate::tools::parse_args(args)?;
    let blocks = store.list_blocked_threads(ChannelId(a.channel_id)).await?;
    Ok(content_json(&blocks))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetWipLimitArgs {
    #[serde(default)]
    limit: Option<i64>,
}

/// Set (or clear) the caller's workspace WIP limit: the max concurrent live
/// claims per member. `limit >= 0` caps (0 freezes); omit/null clears it
/// (unlimited). `workspace:write`.
pub(super) async fn set_wip_limit(
    store: &Arc<dyn Store>,
    auth: &AuthContext,
    args: &Value,
) -> Result<Value, McpError> {
    let a: SetWipLimitArgs = crate::tools::parse_args(args)?;
    if let Some(limit) = a.limit
        && limit < 0
    {
        return Err(McpError::InvalidParams("limit must be >= 0".into()));
    }
    store.set_wip_limit(auth.workspace_id(), a.limit).await?;
    Ok(content_json(&json!({ "limit": a.limit })))
}

/// The caller's workspace WIP limit, or null (unlimited). `workspace:read`.
pub(super) async fn get_wip_limit(
    store: &Arc<dyn Store>,
    auth: &AuthContext,
    _args: &Value,
) -> Result<Value, McpError> {
    let limit = store.get_wip_limit(auth.workspace_id()).await?;
    Ok(content_json(&json!({ "limit": limit })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MemberWipArgs {
    member_id: uuid::Uuid,
}

/// A member's live-claim count vs the workspace WIP limit. Member-scoped (the
/// member's own workspace). `workspace:read`.
pub(super) async fn get_member_wip(
    store: &Arc<dyn Store>,
    auth: &AuthContext,
    args: &Value,
) -> Result<Value, McpError> {
    let a: MemberWipArgs = crate::tools::parse_args(args)?;
    let member_id = MemberId(a.member_id);
    // Another workspace's member: its claims and limit are not ours to read.
    let member = super::requested_member(store.as_ref(), auth, member_id).await?;
    let live_claims = store.count_live_claims(member_id).await?;
    let limit = store.get_wip_limit(member.workspace_id).await?;
    Ok(content_json(
        &json!({ "live_claims": live_claims, "limit": limit }),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListAssignedThreadsArgs {
    member_id: uuid::Uuid,
}

/// A member's assigned-thread queue. A member-scoped aggregate read: the
/// pre-dispatch channel gate can't cover a `member_id` arg, so this filters the
/// result to threads the caller can access (like `search_messages`).
pub(super) async fn list_assigned_threads(
    store: &Arc<dyn Store>,
    auth: &AuthContext,
    args: &Value,
) -> Result<Value, McpError> {
    let a: ListAssignedThreadsArgs = crate::tools::parse_args(args)?;
    let member_id = MemberId(a.member_id);
    let member = super::requested_member(store.as_ref(), auth, member_id).await?;
    let threads = store
        .list_assigned_threads(member.workspace_id, member_id)
        .await?;
    let mut visible = Vec::with_capacity(threads.len());
    for t in threads {
        if maidan_auth::can_access_thread(store.as_ref(), auth, t.id).await? {
            visible.push(t);
        }
    }
    Ok(content_json(&visible))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ClaimNextThreadArgs {
    channel_id: uuid::Uuid,
    /// Lease in seconds (1 s to 7 days); the claim is reclaimable after it
    /// lapses. Omitted, the server's default lease applies.
    #[serde(default)]
    lease_secs: Option<i64>,
    /// Only a thread whose footprint names this repository, or a review whose
    /// `repo` attribute names it.
    #[serde(default)]
    repo: Option<String>,
    /// Only a thread routed to this engine; a thread routed to another
    /// engine, or not routed at all, is never handed over.
    #[serde(default)]
    engine: Option<maidan_types::TaskEngine>,
    /// The service lane the claimer runs in: among threads of equal priority
    /// and wait, threads in it come first, then unlaned ones, then other
    /// lanes. Omitted, unlaned threads win the tie.
    #[serde(default)]
    lane: Option<maidan_types::TaskLane>,
    /// Only a thread of this kind; a thread that never named its kind is a
    /// change. A review seat asks for reviews in its repository, with no
    /// engine, so it is handed every review there whatever engine wrote the
    /// change.
    #[serde(default)]
    kind: Option<maidan_types::TaskKind>,
}

/// The repository a claimer serves, normalized as footprints store it.
fn claim_repo(repo: Option<&str>) -> Result<Option<String>, McpError> {
    repo.map(|repo| {
        maidan_types::normalize_repo(repo)
            .map_err(|e| McpError::InvalidParams(format!("repo: {e}")))
    })
    .transpose()
}

/// Atomically claim the oldest claimable thread in a channel. Channel access is
/// enforced pre-dispatch (the `channel_id` arg). Returns the claimed thread
/// plus a content-addressed pin, or `null` when there is no claimable work.
pub(super) async fn claim_next_thread(
    server: &crate::server::McpServer,
    auth: &AuthContext,
    args: &Value,
) -> Result<Value, McpError> {
    let a: ClaimNextThreadArgs = crate::tools::parse_args(args)?;
    let lease_secs = server.claim_lease_policy().lease_for(a.lease_secs)?;
    let repo = claim_repo(a.repo.as_deref())?;
    let member_id = auth.member_id();
    // WIP limit: a capped member is dispatched nothing (null), the same shape
    // as an empty queue.
    let channel = server.store.get_channel(ChannelId(a.channel_id)).await?;
    if at_wip_limit(server.store.as_ref(), channel.workspace_id, member_id).await? {
        return Ok(content_json(&Value::Null));
    }
    // Atomic: `_with_event` appends the events in the claim's tx and returns
    // them — the reclaim's ThreadAssignmentChanged, PRECEDED by a ClaimExpired
    // when the claim took over an expired lease (the dead holder). The old
    // non-event path dropped ClaimExpired entirely on the agent surface.
    let claimed = server
        .store
        .claim_next_thread_with_event(
            ChannelId(a.channel_id),
            member_id,
            Some(lease_secs),
            repo.as_deref(),
            a.engine,
            a.lane,
            a.kind,
        )
        .await?;
    publish_claim(server, claimed).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ClaimNextWorkspaceThreadArgs {
    workspace_id: uuid::Uuid,
    #[serde(default)]
    lease_secs: Option<i64>,
    #[serde(default)]
    repo: Option<String>,
    #[serde(default)]
    engine: Option<maidan_types::TaskEngine>,
    #[serde(default)]
    lane: Option<maidan_types::TaskLane>,
    #[serde(default)]
    kind: Option<maidan_types::TaskKind>,
    /// With nothing claimable now, wait up to this long for work to become
    /// claimable and claim it, instead of answering null at once.
    #[serde(default)]
    wait_ms: Option<i64>,
}

/// The events after which work may have become claimable: a new thread, a
/// dependency finishing, a claim released or expiring, a thread reopened.
const CLAIMABLE_SIGNALS: [EventKind; 5] = [
    EventKind::ThreadCreated,
    EventKind::ThreadReady,
    EventKind::ThreadAssignmentChanged,
    EventKind::ClaimExpired,
    EventKind::ThreadStateChanged,
];

/// `claim_next_thread` across every channel of the caller's workspace it may
/// read. The workspace is checked against the token before dispatch
/// (`enforce_workspace_scope`), and here again because a required argument
/// deserves its own check rather than a gate that skips what it cannot parse.
/// The store applies the per-thread read rule.
pub(super) async fn claim_next_workspace_thread(
    server: &crate::server::McpServer,
    auth: &AuthContext,
    args: &Value,
) -> Result<Value, McpError> {
    let a: ClaimNextWorkspaceThreadArgs = crate::tools::parse_args(args)?;
    let lease_secs = server.claim_lease_policy().lease_for(a.lease_secs)?;
    let repo = claim_repo(a.repo.as_deref())?;
    let workspace_id = WorkspaceId(a.workspace_id);
    auth.ensure_workspace(workspace_id)?;
    // Subscribed before the first attempt, so work filed between an empty
    // claim and the wait still wakes it. No bus, or no wait asked: one try.
    let wait_ms = a.wait_ms.unwrap_or(0).clamp(0, MAX_WAIT_MS);
    let mut signals = match (wait_ms > 0, server.event_bus.as_ref()) {
        (true, Some(bus)) => Some(
            bus.subscribe(EventFilter {
                workspace_id: Some(workspace_id),
                kinds: Some(CLAIMABLE_SIGNALS.into_iter().collect()),
                ..EventFilter::default()
            })
            .await
            .map_err(|e| McpError::Internal(e.to_string()))?,
        ),
        _ => None,
    };
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(wait_ms as u64);
    let mut waited_out = false;
    loop {
        if at_wip_limit(server.store.as_ref(), workspace_id, auth.member_id()).await? {
            return Ok(content_json(&Value::Null));
        }
        let claimed = server
            .store
            .claim_next_workspace_thread_with_event(
                workspace_id,
                auth.member_id(),
                Some(lease_secs),
                repo.as_deref(),
                a.engine,
                a.lane,
                a.kind,
            )
            .await?;
        let wait_on = claimed.0.is_none() && !waited_out;
        let Some(stream) = signals.as_mut().filter(|_| wait_on) else {
            return publish_claim(server, claimed).await;
        };
        publish_claim(server, claimed).await?;
        match tokio::time::timeout_at(deadline, stream.next()).await {
            // Time alone frees some work, and no event says so: a capacity
            // hold or an empty release's backoff runs out, or a thread stops
            // being kept for someone else. So the deadline is one last try.
            Err(_) => waited_out = true,
            Ok(None) => return Ok(content_json(&Value::Null)),
            Ok(Some(_)) => {}
        }
    }
}

/// Publish a `claim_next`'s events in order and shape its answer.
async fn publish_claim(
    server: &crate::server::McpServer,
    (claimed, events): (Option<Thread>, Vec<StoredEvent>),
) -> Result<Value, McpError> {
    for stored in &events {
        server.publish_stored(stored).await;
    }
    match claimed {
        None => Ok(content_json(&Value::Null)),
        Some(thread) => {
            let thread_id = thread.id;
            let mut claimed = maidan_types::claimed_thread(thread, &events)
                .map_err(|e| McpError::Internal(e.to_string()))?;
            // Added after the pin, so the pin stays the hash of the row the
            // store returned.
            claimed.thread.attributes = claim_attributes(server.store.as_ref(), thread_id).await;
            crate::claim_lease::attach_handover(server.store.as_ref(), &mut claimed.thread).await;
            Ok(content_json(&claimed))
        }
    }
}

/// The claimed task's attributes for the claim answer, so a claimant knows
/// the kind, engine and acceptance of what it was just handed. Best effort:
/// the claim has already happened, and losing its answer to a failed read
/// would strand the lease.
async fn claim_attributes(
    store: &dyn maidan_store::Store,
    thread_id: maidan_types::ThreadId,
) -> Option<maidan_types::TaskAttributes> {
    match store.get_thread_attributes(thread_id).await {
        Ok(attributes) => Some(attributes),
        Err(err) => {
            tracing::warn!(thread_id = %thread_id.0, error = %err, "claim: attributes not read");
            None
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RenewClaimArgs {
    thread_id: uuid::Uuid,
    claim_lease_id: uuid::Uuid,
    lease_secs: i64,
}

/// Extend a claimed thread's lease (heartbeat), only for the current assignee
/// holding the matching fencing token. `claim_lease_id` is the value from the
/// claiming response's `Thread.claim_lease_id`; a stale holder presents an
/// outdated token, or one whose lease expired, and is refused with
/// [`crate::error::CLAIM_LOST_CODE`]. Thread access is enforced pre-dispatch
/// (the `thread_id` arg).
pub(super) async fn renew_claim(
    server: &crate::server::McpServer,
    auth: &AuthContext,
    args: &Value,
) -> Result<Value, McpError> {
    let a: RenewClaimArgs = crate::tools::parse_args(args)?;
    let lease_secs = crate::claim_lease::check_lease_secs(a.lease_secs)?;
    let thread = server
        .store
        .renew_claim(
            ThreadId(a.thread_id),
            auth.member_id(),
            ClaimLeaseId(a.claim_lease_id),
            lease_secs,
        )
        .await?;
    Ok(content_json(&thread))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AcknowledgeClaimArgs {
    thread_id: uuid::Uuid,
    claim_lease_id: uuid::Uuid,
}

/// Acknowledge a claim and start the working clock, for the current holder
/// presenting the matching fencing token under a live lease. Idempotent (the
/// first start time wins). A stale or expired lease is refused with
/// [`crate::error::CLAIM_LOST_CODE`], as `renew_claim` is. Thread access is
/// enforced pre-dispatch (the `thread_id` arg).
pub(super) async fn acknowledge_claim(
    server: &crate::server::McpServer,
    auth: &AuthContext,
    args: &Value,
) -> Result<Value, McpError> {
    let a: AcknowledgeClaimArgs = crate::tools::parse_args(args)?;
    let thread = server
        .store
        .acknowledge_claim(
            ThreadId(a.thread_id),
            auth.member_id(),
            ClaimLeaseId(a.claim_lease_id),
        )
        .await?;
    maidan_observability::observe_stage(
        maidan_observability::ThreadStage::Acknowledge,
        ThreadId(a.thread_id),
        None,
        None,
    );
    Ok(content_json(&thread))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CheckpointClaimArgs {
    thread_id: uuid::Uuid,
    claim_lease_id: uuid::Uuid,
    #[serde(default)]
    done: Option<String>,
    #[serde(default)]
    remaining: Option<String>,
    #[serde(default)]
    next_step: Option<String>,
    #[serde(default)]
    branch: Option<String>,
    #[serde(default)]
    head_sha: Option<String>,
}

/// Leave a note of where the work stands for whoever holds the task next. The
/// newest replaces the last. A stale or expired lease is refused with
/// [`crate::error::CLAIM_LOST_CODE`], as `renew_claim` is. Thread access is
/// enforced pre-dispatch (the `thread_id` arg).
pub(super) async fn checkpoint_claim(
    server: &crate::server::McpServer,
    auth: &AuthContext,
    args: &Value,
) -> Result<Value, McpError> {
    let a: CheckpointClaimArgs = crate::tools::parse_args(args)?;
    let checkpoint = maidan_types::NewClaimCheckpoint {
        done: a.done,
        remaining: a.remaining,
        next_step: a.next_step,
        branch: a.branch,
        head_sha: a.head_sha,
    }
    .checked()
    .map_err(McpError::InvalidParams)?;
    let written = server
        .store
        .write_claim_checkpoint(
            ThreadId(a.thread_id),
            auth.member_id(),
            ClaimLeaseId(a.claim_lease_id),
            checkpoint,
        )
        .await?;
    Ok(content_json(&written))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReleaseClaimArgs {
    thread_id: uuid::Uuid,
    claim_lease_id: uuid::Uuid,
    #[serde(default)]
    decline: Option<maidan_types::DeclineReason>,
    #[serde(default)]
    until: Option<chrono::DateTime<chrono::Utc>>,
}

/// Release a claim (graceful handoff): the current holder returns the thread to
/// the queue by presenting its fencing token, instead of waiting for the lease
/// to lapse. A stale or expired lease is refused with
/// [`crate::error::CLAIM_LOST_CODE`], as `renew_claim` is. Thread access is
/// enforced pre-dispatch. Emits `ThreadAssignmentChanged`. A `decline` also
/// tells `claim_next` not to hand this thread back to this member, or, for
/// `no_capacity`, to hand it nothing until `until`; it is part of the fenced
/// release, so only the holder records one, for itself.
pub(super) async fn release_claim(
    server: &crate::server::McpServer,
    auth: &AuthContext,
    args: &Value,
) -> Result<Value, McpError> {
    let a: ReleaseClaimArgs = crate::tools::parse_args(args)?;
    let decline = maidan_types::ClaimDecline::requested(a.decline, a.until, chrono::Utc::now())
        .map_err(McpError::InvalidParams)?;
    let member = auth.member_id();
    // Atomic: release + ThreadAssignmentChanged in one tx.
    let (thread, stored) = server
        .store
        .release_claim_with_event(
            ThreadId(a.thread_id),
            member,
            ClaimLeaseId(a.claim_lease_id),
            decline,
        )
        .await?;
    server.publish_stored(&stored).await;
    Ok(content_json(&thread))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReleaseOwnClaimsArgs {
    workspace_id: uuid::Uuid,
    #[serde(default)]
    note: Option<String>,
}

/// Release every live claim the calling member holds in its workspace, for a
/// claimant that restarted: the old process's fencing tokens died with it, so
/// `release_claim` cannot be called, and without this the work would wait out
/// each lease. There is no member argument: the member is the token's, so a
/// call can never touch another member's claims. Each release is the one
/// `release_claim` makes, fenced by the lease the store reads in the same
/// transaction; the old process's next renew or result write is then refused.
pub(super) async fn release_own_claims(
    server: &crate::server::McpServer,
    auth: &AuthContext,
    args: &Value,
) -> Result<Value, McpError> {
    let a: ReleaseOwnClaimsArgs = crate::tools::parse_args(args)?;
    let workspace_id = WorkspaceId(a.workspace_id);
    // Also checked before dispatch; repeated so the handler never acts on a
    // workspace the token was not minted for, whoever calls it.
    auth.ensure_workspace(workspace_id)?;
    let note = release_note(a.note).map_err(McpError::InvalidParams)?;
    let released = server
        .store
        .release_member_claims_with_events(workspace_id, auth.member_id(), Some(note))
        .await?;
    let mut thread_ids = Vec::with_capacity(released.len());
    for (thread, stored) in &released {
        server.publish_stored(stored).await;
        thread_ids.push(thread.id);
    }
    Ok(content_json(&ReleasedClaims {
        released: thread_ids,
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetThreadFootprintArgs {
    thread_id: uuid::Uuid,
    repo: String,
    mode: FootprintMode,
    #[serde(default)]
    items: Vec<FootprintItem>,
}

/// Declare what part of a repository a thread's work touches; no items clears
/// it. On a claimed thread, a footprint that overlaps another live claim is
/// refused with [`McpError::FootprintConflict`] and nothing is stored. Thread
/// access is enforced pre-dispatch. The MCP twin of `PUT
/// /threads/:id/footprint`.
pub(super) async fn set_thread_footprint(
    store: &Arc<dyn Store>,
    args: &Value,
) -> Result<Value, McpError> {
    let a: SetThreadFootprintArgs = crate::tools::parse_args(args)?;
    let thread_id = ThreadId(a.thread_id);
    let footprint = Footprint {
        repo: a.repo,
        mode: a.mode,
        items: a.items,
    }
    .validated()
    .map_err(McpError::InvalidParams)?;
    let footprint = (!footprint.items.is_empty()).then_some(footprint);
    let conflicts = store.set_thread_footprint(thread_id, footprint).await?;
    if !conflicts.is_empty() {
        return Err(McpError::FootprintConflict(conflicts));
    }
    Ok(content_json(&store.get_thread_footprint(thread_id).await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetThreadAttributesArgs {
    thread_id: uuid::Uuid,
    kind: maidan_types::TaskKind,
    #[serde(default)]
    engine: Option<maidan_types::TaskEngine>,
    #[serde(default)]
    threat_model: bool,
    #[serde(default)]
    size: Option<maidan_types::TaskSize>,
    #[serde(default)]
    acceptance: Option<String>,
    #[serde(default)]
    linear_issue: Option<String>,
    #[serde(default)]
    tier: Option<maidan_types::TaskTier>,
    #[serde(default)]
    lane: Option<maidan_types::TaskLane>,
    #[serde(default)]
    author_family: Option<String>,
    #[serde(default)]
    repo: Option<String>,
}

/// Replace a thread's task attributes whole: what kind of work it is, who
/// or what it is routed to, and whether it needs a threat model. Thread
/// access is enforced pre-dispatch. The MCP twin of
/// `PUT /threads/:id/attributes`.
pub(super) async fn set_thread_attributes(
    store: &Arc<dyn Store>,
    auth: &AuthContext,
    args: &Value,
) -> Result<Value, McpError> {
    let a: SetThreadAttributesArgs = crate::tools::parse_args(args)?;
    let set = store
        .set_thread_attributes(
            ThreadId(a.thread_id),
            maidan_types::TaskAttributes {
                kind: a.kind,
                engine: a.engine,
                threat_model: a.threat_model,
                size: a.size,
                acceptance: a.acceptance,
                linear_issue: a.linear_issue,
                tier: a.tier,
                lane: a.lane,
                review_family: None,
                author_family: a.author_family,
                repo: a.repo,
                // The MCP twin does not name a preferred claimant yet; a set
                // replaces every field, as `PUT /threads/:id/attributes` does.
                preferred_claimant: None,
                prefer_until: None,
            }
            .validated()
            .map_err(|e| McpError::InvalidParams(format!("attributes: {e}")))?,
        )
        .await;
    let stored = match set {
        Ok(stored) => stored,
        Err(err) => return Err(disclose_holder(store.as_ref(), auth, err).await),
    };
    Ok(content_json(&stored))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SubmitPlanArgs {
    thread_id: uuid::Uuid,
    lease_id: ClaimLeaseId,
    children: Vec<PlanChild>,
}

/// Make a plan parent's children, with their attributes, footprints and
/// dependency edges, in one transaction. Thread access is enforced
/// pre-dispatch; the store checks the caller holds the parent's live claim
/// under `lease_id`. The MCP twin of `POST /threads/:id/plan`.
pub(super) async fn submit_plan(
    server: &crate::server::McpServer,
    auth: &AuthContext,
    args: &Value,
) -> Result<Value, McpError> {
    let a: SubmitPlanArgs = crate::tools::parse_args(args)?;
    let plan = SubmitPlan {
        lease_id: a.lease_id,
        children: a.children,
    }
    .checked()
    .map_err(McpError::InvalidParams)?;
    let held = plan.needs_hold();
    let outcome = server
        .store
        .submit_plan(ThreadId(a.thread_id), auth.member_id(), plan)
        .await?;
    match outcome {
        PlanOutcome::Created { children, events } => {
            for stored in &events {
                server.publish_stored(stored).await;
            }
            Ok(content_json(
                &json!({ "children": children, "replayed": false, "held": held }),
            ))
        }
        PlanOutcome::Replayed(children) => Ok(content_json(
            &json!({ "children": children, "replayed": true, "held": held }),
        )),
        PlanOutcome::Conflict(children) => Err(McpError::PlanConflict(children)),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AmendPlanArgs {
    thread_id: uuid::Uuid,
    lease_id: ClaimLeaseId,
    #[serde(default)]
    cancel: Vec<String>,
    #[serde(default)]
    add: Vec<PlanChild>,
    #[serde(default)]
    rewire: Vec<maidan_types::PlanRewire>,
    #[serde(default)]
    reason: Option<String>,
}

/// Change a submitted plan in one transaction: cancel unclaimed children,
/// add children, rewire unclaimed children's dependencies. Thread access is
/// enforced pre-dispatch; the store checks the parent's live claim. The MCP
/// twin of `POST /threads/:id/plan/amend`.
pub(super) async fn amend_plan(
    server: &crate::server::McpServer,
    auth: &AuthContext,
    args: &Value,
) -> Result<Value, McpError> {
    let a: AmendPlanArgs = crate::tools::parse_args(args)?;
    let amend = maidan_types::AmendPlan {
        lease_id: a.lease_id,
        cancel: a.cancel,
        add: a.add,
        rewire: a.rewire,
        reason: a.reason,
    }
    .checked()
    .map_err(McpError::InvalidParams)?;
    let outcome = server
        .store
        .amend_plan(ThreadId(a.thread_id), auth.member_id(), amend)
        .await?;
    for stored in &outcome.events {
        server.publish_stored(stored).await;
    }
    Ok(content_json(&outcome.amendment))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WatchPullArgs {
    workspace_id: uuid::Uuid,
    repo: String,
    pull_number: i64,
    #[serde(default)]
    channel_id: Option<uuid::Uuid>,
    #[serde(default)]
    title: Option<String>,
}

/// Watch a pull request's checks, as `POST /workspaces/{id}/pull-watches`
/// does. The workspace and a named channel are checked before dispatch.
pub(super) async fn watch_pull(
    server: &crate::server::McpServer,
    auth: &AuthContext,
    args: &Value,
) -> Result<Value, McpError> {
    let a: WatchPullArgs = crate::tools::parse_args(args)?;
    let workspace_id = maidan_types::WorkspaceId(a.workspace_id);
    let repo = maidan_types::normalize_repo(&a.repo)
        .map_err(|e| McpError::InvalidParams(format!("repo: {e}")))?;
    if a.pull_number < 1 {
        return Err(McpError::InvalidParams("pull_number: is at least 1".into()));
    }
    let store = server.store.as_ref();
    if !maidan_store::pull_watch::repo_blessed(store, workspace_id, &repo).await? {
        return Err(McpError::Forbidden(format!(
            "`{repo}` is not in the workspace egress allowlist"
        )));
    }
    let outcome = maidan_store::pull_watch::watch_pull(
        store,
        maidan_store::pull_watch::WatchRequest {
            workspace_id,
            repo,
            pull_number: a.pull_number,
            channel_id: a.channel_id.map(ChannelId),
            title: a.title,
            created_by: Some(auth.member_id()),
        },
    )
    .await?;
    if !outcome.watched.created {
        maidan_auth::ensure_thread_access(store, auth, outcome.watched.thread_id).await?;
    }
    for stored in &outcome.events {
        server.publish_stored(stored).await;
    }
    Ok(content_json(&outcome.watched))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListActiveClaimsArgs {
    workspace_id: uuid::Uuid,
    #[serde(default)]
    repo: Option<String>,
}

/// The workspace's live claims with their footprints, in one repository when
/// `repo` is given, limited to threads the caller may read. The MCP twin of
/// `GET /workspaces/:wid/claims`.
pub(super) async fn list_active_claims(
    store: &Arc<dyn Store>,
    auth: &AuthContext,
    args: &Value,
) -> Result<Value, McpError> {
    let a: ListActiveClaimsArgs = crate::tools::parse_args(args)?;
    let workspace_id = WorkspaceId(a.workspace_id);
    auth.ensure_workspace(workspace_id)?;
    let repo = a
        .repo
        .map(|repo| normalize_repo(&repo).map_err(McpError::InvalidParams))
        .transpose()?;
    let claims = store
        .list_active_claims(workspace_id, repo, auth.member_id())
        .await?;
    Ok(content_json(&claims))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AddThreadDependencyArgs {
    thread_id: uuid::Uuid,
    depends_on_thread_id: uuid::Uuid,
}

/// Add a task-dependency edge: the path/`thread_id` task depends on
/// `depends_on_thread_id`. The primary `thread_id`'s channel access is enforced
/// pre-dispatch; the `depends_on` thread is checked here (the gate covers only
/// one id), plus a same-workspace guard. Idempotent; a self-dependency is
/// rejected.
pub(super) async fn add_thread_dependency(
    store: &Arc<dyn Store>,
    auth: &AuthContext,
    args: &Value,
) -> Result<Value, McpError> {
    let a: AddThreadDependencyArgs = crate::tools::parse_args(args)?;
    let thread_id = ThreadId(a.thread_id);
    let depends_on = ThreadId(a.depends_on_thread_id);
    let ctx = resolve_thread_context(store.as_ref(), thread_id)
        .await
        .map_err(|e| McpError::InvalidParams(e.to_string()))?;
    let dep_ctx = resolve_thread_context(store.as_ref(), depends_on)
        .await
        .map_err(|e| McpError::InvalidParams(e.to_string()))?;
    if dep_ctx.workspace_id != ctx.workspace_id {
        return Err(McpError::InvalidParams(
            "dependency thread is in a different workspace".into(),
        ));
    }
    maidan_auth::ensure_thread_access(store.as_ref(), auth, depends_on).await?;
    store.add_thread_dependency(thread_id, depends_on).await?;
    Ok(content_json(&json!({ "ok": true })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ThreadDepsArgs {
    thread_id: uuid::Uuid,
}

/// A task's dependencies + whether it is ready (all deps terminal). Channel
/// access is enforced pre-dispatch (the `thread_id` arg).
pub(super) async fn list_thread_dependencies(
    store: &Arc<dyn Store>,
    args: &Value,
) -> Result<Value, McpError> {
    let a: ThreadDepsArgs = crate::tools::parse_args(args)?;
    let thread_id = ThreadId(a.thread_id);
    let dependencies = store.list_thread_dependencies(thread_id).await?;
    let ready = store.thread_dependencies_satisfied(thread_id).await?;
    Ok(content_json(
        &json!({ "dependencies": dependencies, "ready": ready }),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct QueueDepthArgs {
    channel_id: uuid::Uuid,
}

/// A channel's task-queue depth: `{open, ready, assigned, blocked}` counts of
/// its open task threads — the MCP twin of `GET /channels/:cid/queue-depth`.
/// Channel access is enforced pre-dispatch (the `channel_id` arg); the counts
/// hold only threads the caller may read, which on the `__dm__` channel is its
/// own DMs.
pub(super) async fn get_queue_depth(
    store: &Arc<dyn Store>,
    auth: &AuthContext,
    args: &Value,
) -> Result<Value, McpError> {
    let a: QueueDepthArgs = crate::tools::parse_args(args)?;
    let depth = store
        .channel_queue_depth(ChannelId(a.channel_id), auth.member_id())
        .await?;
    Ok(content_json(&depth))
}

/// A channel's occupancy: `{open, queued, claimed, working, blocked}` — the
/// two-clocks refinement of `get_queue_depth`, splitting held work into
/// `claimed` (not yet acknowledged) and `working`. The MCP twin of `GET
/// /channels/:cid/occupancy`. Channel access is enforced pre-dispatch.
pub(super) async fn get_channel_occupancy(
    store: &Arc<dyn Store>,
    auth: &AuthContext,
    args: &Value,
) -> Result<Value, McpError> {
    let a: QueueDepthArgs = crate::tools::parse_args(args)?;
    let occupancy = store
        .channel_occupancy(ChannelId(a.channel_id), auth.member_id())
        .await?;
    Ok(content_json(&occupancy))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkspaceQueueArgs {
    workspace_id: uuid::Uuid,
}

/// The workspace a workspace-wide count names, which must be the caller's. The
/// pre-dispatch workspace gate checks it too, but it passes what it cannot
/// parse, and a required argument deserves its own check.
fn queue_workspace(auth: &AuthContext, args: &Value) -> Result<WorkspaceId, McpError> {
    let a: WorkspaceQueueArgs = crate::tools::parse_args(args)?;
    let workspace_id = WorkspaceId(a.workspace_id);
    auth.ensure_workspace(workspace_id)?;
    Ok(workspace_id)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkspaceQueueDepthArgs {
    workspace_id: uuid::Uuid,
    #[serde(default)]
    repo: Option<String>,
    #[serde(default)]
    engine: Option<maidan_types::TaskEngine>,
    #[serde(default)]
    kind: Option<maidan_types::TaskKind>,
    #[serde(default)]
    claimable_by: Option<maidan_types::QueueClaimer>,
}

/// `get_queue_depth` across every channel of the caller's workspace: the sum of
/// the depths of the channels it may read, counting a DM only for its
/// participants, narrowed by `claim_next_workspace_thread`'s `repo`, `engine`
/// and `kind`, and with `claimable_by: me` to what it would hand the caller.
/// The MCP twin of `GET /workspaces/:wid/queue-depth`.
pub(super) async fn get_workspace_queue_depth(
    store: &Arc<dyn Store>,
    auth: &AuthContext,
    args: &Value,
) -> Result<Value, McpError> {
    let a: WorkspaceQueueDepthArgs = crate::tools::parse_args(args)?;
    let repo = claim_repo(a.repo.as_deref())?;
    let workspace_id = WorkspaceId(a.workspace_id);
    auth.ensure_workspace(workspace_id)?;
    let depth = store
        .workspace_queue_depth(
            workspace_id,
            auth.member_id(),
            repo.as_deref(),
            a.engine,
            a.kind,
            a.claimable_by.is_some(),
        )
        .await?;
    Ok(content_json(&depth))
}

/// `get_channel_occupancy` across every channel of the caller's workspace, as
/// `get_workspace_queue_depth` is to the channel depth. The MCP twin of `GET
/// /workspaces/:wid/occupancy`.
pub(super) async fn get_workspace_occupancy(
    store: &Arc<dyn Store>,
    auth: &AuthContext,
    args: &Value,
) -> Result<Value, McpError> {
    let workspace_id = queue_workspace(auth, args)?;
    let occupancy = store
        .workspace_occupancy(workspace_id, auth.member_id())
        .await?;
    Ok(content_json(&occupancy))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetThreadLineageArgs {
    thread_id: uuid::Uuid,
    parent_run_id: String,
}

/// Home a producer's `run_id` on a thread as `parent_run_id`. The value is the
/// producer's string — Maidan does not mint a parallel id. Thread access is
/// enforced pre-dispatch. Empty / whitespace / over-long → `InvalidParams`.
pub(super) async fn set_thread_lineage(
    store: &Arc<dyn Store>,
    args: &Value,
) -> Result<Value, McpError> {
    let a: SetThreadLineageArgs = crate::tools::parse_args(args)?;
    let lineage = store
        .set_thread_lineage(ThreadId(a.thread_id), &a.parent_run_id)
        .await?;
    Ok(content_json(&lineage))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GetThreadLineageArgs {
    thread_id: uuid::Uuid,
}

/// A thread's run lineage, or `null` until one is set. Thread access is
/// enforced pre-dispatch.
pub(super) async fn get_thread_lineage(
    store: &Arc<dyn Store>,
    args: &Value,
) -> Result<Value, McpError> {
    let a: GetThreadLineageArgs = crate::tools::parse_args(args)?;
    let lineage = store.get_thread_lineage(ThreadId(a.thread_id)).await?;
    Ok(content_json(&lineage))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RunLineageArgs {
    parent_run_id: String,
}

fn require_parent_run_id(raw: &str) -> Result<&str, McpError> {
    normalize_parent_run_id(raw).ok_or_else(|| {
        McpError::InvalidParams(
            "parent_run_id must be a non-empty producer run id (max 256 bytes)".into(),
        )
    })
}

/// Threads in the caller's workspace that share a producer `parent_run_id`.
/// Private-channel rows the caller cannot access are dropped. F7 mute is not
/// consulted.
pub(super) async fn list_run_threads(
    store: &Arc<dyn Store>,
    auth: &AuthContext,
    args: &Value,
) -> Result<Value, McpError> {
    let a: RunLineageArgs = crate::tools::parse_args(args)?;
    let parent_run_id = require_parent_run_id(&a.parent_run_id)?;
    let threads = store
        .list_threads_for_run(auth.workspace_id(), parent_run_id)
        .await?;
    let mut visible = Vec::with_capacity(threads.len());
    for t in threads {
        if maidan_auth::can_access_thread(store.as_ref(), auth, t.id).await? {
            visible.push(t);
        }
    }
    Ok(content_json(&visible))
}

/// Nested occupancy for a producer run: queued / claimed / working / blocked
/// across every **open** thread that shares `parent_run_id` and that the caller
/// can read. F7 mute stays orthogonal. Empty / unknown run → zeros, not an
/// error.
pub(super) async fn get_run_occupancy(
    store: &Arc<dyn Store>,
    auth: &AuthContext,
    args: &Value,
) -> Result<Value, McpError> {
    let a: RunLineageArgs = crate::tools::parse_args(args)?;
    let parent_run_id = require_parent_run_id(&a.parent_run_id)?;
    let occupancy = store
        .run_occupancy(auth.workspace_id(), auth.member_id(), parent_run_id)
        .await?;
    Ok(content_json(&occupancy))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetThreadResultArgs {
    thread_id: uuid::Uuid,
    result: Value,
    /// The caller's live claim: the claim response's `thread.claim_lease_id`.
    claim_lease_id: uuid::Uuid,
}

/// Attach a task's structured result. Upserts one result per thread
/// (`produced_by` is the caller) and publishes a `ThreadResultSet` event so
/// waiters (`wait_for_result`) wake. Thread access is enforced pre-dispatch
/// (the `thread_id` arg).
pub(super) async fn set_thread_result(
    server: &crate::server::McpServer,
    auth: &AuthContext,
    args: &Value,
) -> Result<Value, McpError> {
    let a: SetThreadResultArgs = crate::tools::parse_args(args)?;
    let thread_id = ThreadId(a.thread_id);
    if let Some(reason) = maidan_types::unroutable_waiter_result(&a.result) {
        return Err(McpError::InvalidParams(reason));
    }
    if server.refuses_workflow_paths()
        && let Some(reason) = maidan_types::workflow_paths_refusal(&a.result)
    {
        return Err(McpError::InvalidParams(reason));
    }
    let result = server
        .store
        .set_thread_result(
            thread_id,
            auth.member_id(),
            ClaimLeaseId(a.claim_lease_id),
            &a.result,
        )
        .await?;
    // Same write-path arm as REST. The bus consumer (383.2) is every-replica /
    // replay; the tool itself must not race a close.
    match server
        .store
        .apply_critical_review_decision(thread_id, auth.member_id(), &a.result)
        .await
    {
        Ok(Some(submission)) => {
            for stored in submission.events() {
                server.publish_stored(stored).await;
            }
        }
        Ok(None) => {}
        Err(err) => tracing::warn!(
            error = %err,
            %thread_id,
            "critical review adapter failed; result is stored"
        ),
    }
    // Same write-path arm as REST 387.2. Best-effort — a lineage hiccup must
    // not undo a stored result.
    if let Some(run_id) = run_id_from_payload(&a.result)
        && let Err(err) = server.store.set_thread_lineage(thread_id, run_id).await
    {
        tracing::warn!(
            error = %err,
            %thread_id,
            "lineage home from result failed; result is stored"
        );
    }
    if server.event_bus.is_some() {
        let ctx = resolve_thread_context(server.store.as_ref(), thread_id)
            .await
            .map_err(|e| McpError::InvalidParams(e.to_string()))?;
        server
            .publish_event(Event::ThreadResultSet {
                occurred_at: Utc::now(),
                workspace_id: ctx.workspace_id,
                channel_id: ctx.channel_id,
                thread_id,
                produced_by: auth.member_id(),
            })
            .await;
    }
    Ok(content_json(&result))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GetThreadResultArgs {
    thread_id: uuid::Uuid,
}

/// Read a task's structured result, or `null` if none has been produced. Thread
/// access is enforced pre-dispatch.
pub(super) async fn get_thread_result(
    store: &Arc<dyn Store>,
    args: &Value,
) -> Result<Value, McpError> {
    let a: GetThreadResultArgs = crate::tools::parse_args(args)?;
    let result = store.get_thread_result(ThreadId(a.thread_id)).await?;
    Ok(content_json(&result))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListThreadResultsArgs {
    /// Exact-match facet on the namespaced `result_kind` string (e.g.
    /// `example.review.result/1`). Absent / empty = every non-tombstoned result.
    #[serde(default)]
    result_kind: Option<String>,
    #[serde(default)]
    limit: Option<i64>,
}

/// Workspace-scoped thread-result list. Optional exact-match `result_kind`
/// facet on the namespaced string — not a closed enum. Workspace comes from
/// `auth.workspace_id`. Private-channel rows the caller cannot access are
/// dropped (the pre-dispatch gate cannot cover an aggregate read).
pub(super) async fn list_thread_results(
    store: &Arc<dyn Store>,
    auth: &AuthContext,
    args: &Value,
) -> Result<Value, McpError> {
    let a: ListThreadResultsArgs = crate::tools::parse_args(args)?;
    let limit = a.limit.unwrap_or(50).clamp(1, 500);
    let results = store
        .list_thread_results(auth.workspace_id(), a.result_kind.as_deref(), limit)
        .await?;
    let mut visible = Vec::with_capacity(results.len());
    for result in results {
        if maidan_auth::can_access_thread(store.as_ref(), auth, result.thread_id).await? {
            visible.push(result);
        }
    }
    Ok(content_json(&visible))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetThreadOwnerArgs {
    thread_id: uuid::Uuid,
    /// The owner to set; omit (or null) to clear the owner.
    #[serde(default)]
    owner_id: Option<uuid::Uuid>,
}

/// Set (or clear, by omitting `owner_id`) a thread's durable owner. Thread
/// access is enforced pre-dispatch. Once an owner is set, the claimer can no
/// longer land its own work (separation of duties, enforced in the FSM
/// transition).
pub(super) async fn set_thread_owner(
    store: &Arc<dyn Store>,
    args: &Value,
) -> Result<Value, McpError> {
    let a: SetThreadOwnerArgs = crate::tools::parse_args(args)?;
    let thread = store
        .set_thread_owner(ThreadId(a.thread_id), a.owner_id.map(MemberId))
        .await?;
    Ok(content_json(&thread))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RenameThreadArgs {
    thread_id: uuid::Uuid,
    title: String,
}

/// Rename a thread. Rejects a blank title. Thread access is enforced
/// pre-dispatch.
pub(super) async fn rename_thread(store: &Arc<dyn Store>, args: &Value) -> Result<Value, McpError> {
    let a: RenameThreadArgs = crate::tools::parse_args(args)?;
    let title = a.title.trim();
    if title.is_empty() {
        return Err(McpError::InvalidParams("title must not be empty".into()));
    }
    let thread = store
        .set_thread_title(ThreadId(a.thread_id), Some(title.to_string()))
        .await?;
    Ok(content_json(&thread))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetThreadSteerArgs {
    thread_id: uuid::Uuid,
    steer: String,
}

/// Set (upsert) a thread's persisted steer. `steered_by` is the caller. Thread
/// access is enforced pre-dispatch.
pub(super) async fn set_thread_steer(
    server: &crate::server::McpServer,
    auth: &AuthContext,
    args: &Value,
) -> Result<Value, McpError> {
    let a: SetThreadSteerArgs = crate::tools::parse_args(args)?;
    let steer = server
        .store
        .set_thread_steer(ThreadId(a.thread_id), auth.member_id(), &a.steer)
        .await?;
    Ok(content_json(&steer))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GetThreadSteerArgs {
    thread_id: uuid::Uuid,
}

/// Read a thread's current steer, or `null` if none is set. A
/// resuming/newly-assigned agent reads this to follow the current steer. Thread
/// access is enforced pre-dispatch.
pub(super) async fn get_thread_steer(
    store: &Arc<dyn Store>,
    args: &Value,
) -> Result<Value, McpError> {
    let a: GetThreadSteerArgs = crate::tools::parse_args(args)?;
    let steer = store.get_thread_steer(ThreadId(a.thread_id)).await?;
    Ok(content_json(&steer))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WaitForResultArgs {
    thread_id: uuid::Uuid,
    /// Long-poll window in milliseconds (default 30 000, clamped 1 000–300 000).
    #[serde(default)]
    timeout_ms: Option<i64>,
    /// Lookback anchor: the caller's high-water `log_id`. When set, replay the
    /// log for a `ThreadResultSet` on this thread with `log_id > since_log_id`
    /// before parking live — so a result produced in the gap before this call
    /// subscribes is not missed.
    #[serde(default)]
    since_log_id: Option<i64>,
}

/// Block until a task's structured result is produced — a `ThreadResultSet`
/// event for `thread_id` — or the timeout lapses. Returns the `ThreadResult`
/// (the payload, fetched after the signal) or `null` on timeout. The
/// coordination wait for the "spawn sub-tasks, wait, aggregate" pattern; the
/// `wait_for_ready` analogue. Thread access is enforced pre-dispatch. **Live**
/// primitive: it only sees results produced *after* it subscribes, so read the
/// current result with `get_thread_result` first (the `GET /mcp/stream` SSE
/// transport, `kinds=thread_result_set`, is the resumable alternative when a
/// missed signal is unacceptable).
pub(super) async fn wait_for_result(
    server: &crate::server::McpServer,
    auth: &AuthContext,
    args: &Value,
) -> Result<Value, McpError> {
    let a: WaitForResultArgs = crate::tools::parse_args(args)?;
    let Some(bus) = server.event_bus.as_ref() else {
        return Err(McpError::InvalidParams(
            "wait_for_result requires an event bus".into(),
        ));
    };
    let wait = a
        .timeout_ms
        .unwrap_or(DEFAULT_WAIT_MS)
        .clamp(1, MAX_WAIT_MS);
    let thread_id = ThreadId(a.thread_id);

    let filter = EventFilter {
        workspace_id: Some(auth.workspace_id()),
        thread_id: Some(thread_id),
        kinds: Some(std::collections::HashSet::from([
            EventKind::ThreadResultSet,
        ])),
        ..EventFilter::default()
    };
    let mut stream = bus
        .subscribe(filter)
        .await
        .map_err(|e| McpError::Internal(e.to_string()))?;

    // Access to `thread_id` is enforced by the pre-dispatch gate; the filter pins
    // the thread, so any event that arrives is the one we're waiting on.
    let store = server.store.as_ref();

    // Where a replay after a lag starts (see `next_visible_event`).
    let cursor = match a.since_log_id {
        Some(since) => since,
        None => store.max_event_id().await?,
    };

    // Lookback: a result set in the gap before this subscribe is still caught.
    // No RBAC re-check — the pre-dispatch gate already cleared the thread.
    // Subscribe-before-lookback keeps it gapless.
    if let Some(since) = a.since_log_id {
        let kinds = std::collections::HashSet::from([EventKind::ThreadResultSet]);
        if lookback_event(
            store,
            auth.workspace_id(),
            &kinds,
            None,
            Some(thread_id),
            since,
            None,
        )
        .await?
        .is_some()
        {
            let result = store.get_thread_result(thread_id).await?;
            return Ok(content_json(&result));
        }
    }

    let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(wait as u64);
    loop {
        let item = match tokio::time::timeout_at(deadline, stream.next()).await {
            // Timed out or the bus closed → no result produced in the window.
            Err(_) | Ok(None) => return Ok(content_json(&Value::Null)),
            Ok(Some(item)) => item,
        };
        match item {
            maidan_bus::BusItem::Event(_) => {}
            // The buffer overflowed and dropped events: a result set among
            // them is in the log; with none, keep waiting on the same deadline.
            maidan_bus::BusItem::Lagged { .. } => {
                let kinds = std::collections::HashSet::from([EventKind::ThreadResultSet]);
                if lookback_event(
                    store,
                    auth.workspace_id(),
                    &kinds,
                    None,
                    Some(thread_id),
                    cursor,
                    None,
                )
                .await?
                .is_none()
                {
                    continue;
                }
            }
        }
        let result = store.get_thread_result(thread_id).await?;
        return Ok(content_json(&result));
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DependencyResultsArgs {
    thread_id: uuid::Uuid,
}

/// Gather the structured results of a parent task's dependencies — the "spawn
/// sub-tasks, wait, aggregate their outputs" read. For each dependency edge of
/// `thread_id`, returns `{thread_id, result}` (result `null` if that dependency
/// hasn't produced one yet), skipping dependencies in channels the caller can't
/// access. The parent's access is enforced pre-dispatch; the dependencies
/// (which may live in other channels) are filtered here, like
/// `list_assigned_threads`.
pub(super) async fn get_dependency_results(
    store: &Arc<dyn Store>,
    auth: &AuthContext,
    args: &Value,
) -> Result<Value, McpError> {
    let a: DependencyResultsArgs = crate::tools::parse_args(args)?;
    let deps = store
        .list_thread_dependencies(ThreadId(a.thread_id))
        .await?;
    let mut out = Vec::with_capacity(deps.len());
    for dep in deps {
        let dep_id = dep.depends_on_thread_id;
        if !maidan_auth::can_access_thread(store.as_ref(), auth, dep_id).await? {
            continue;
        }
        // Project to the raw payload (or null) — the parent wants each
        // dependency's output, not the provenance envelope. `null` marks a
        // dependency that hasn't produced a result yet.
        let result = store.get_thread_result(dep_id).await?.map(|r| r.result);
        out.push(json!({ "thread_id": dep_id, "result": result }));
    }
    Ok(content_json(&json!({ "dependencies": out })))
}

/// Where a `wait_for_*` looks: a workspace, narrowed to a channel and/or a
/// thread when given. The workspace is the caller's, and access to a named
/// channel or thread is checked before dispatch.
pub(super) struct EventWait {
    pub(super) tool: &'static str,
    pub(super) workspace_id: WorkspaceId,
    pub(super) kinds: std::collections::HashSet<EventKind>,
    pub(super) channel_id: Option<ChannelId>,
    pub(super) thread_id: Option<ThreadId>,
    /// The window, clamped to `min_ms..=MAX_WAIT_MS` (default
    /// `DEFAULT_WAIT_MS`).
    pub(super) timeout_ms: Option<i64>,
    pub(super) min_ms: i64,
    pub(super) since_log_id: Option<i64>,
}

/// Block until an event of one of `wait.kinds` the caller may read arrives,
/// or the window lapses: returns its `log_id` and the event, or `None` on
/// timeout. An event the caller may not read (a private channel it is not in,
/// a DM it is not part of) is skipped, not revealed, on both the lookback and
/// the live path, by the rule the live streams apply. Read access is decided
/// once per thread or channel for the wait, so a membership revoked during it
/// takes effect on the next call. The subscription opens before the lookback
/// runs, so an event written between the two is caught by one or the other,
/// and the deadline is fixed when the wait starts. When the subscription falls
/// behind the bus and events are dropped, the log is replayed from the last
/// event seen, so a dropped match is still the one answered.
pub(super) async fn next_visible_event(
    server: &crate::server::McpServer,
    auth: &AuthContext,
    wait: EventWait,
) -> Result<Option<(i64, Event)>, McpError> {
    let Some(bus) = server.event_bus.as_ref() else {
        return Err(McpError::InvalidParams(format!(
            "{} requires an event bus",
            wait.tool
        )));
    };
    let window = wait
        .timeout_ms
        .unwrap_or(DEFAULT_WAIT_MS)
        .clamp(wait.min_ms, MAX_WAIT_MS);
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(window as u64);

    let filter = EventFilter {
        workspace_id: Some(wait.workspace_id),
        channel_id: wait.channel_id,
        thread_id: wait.thread_id,
        kinds: Some(wait.kinds.clone()),
        ..EventFilter::default()
    };
    let mut stream = bus
        .subscribe(filter)
        .await
        .map_err(|e| McpError::Internal(e.to_string()))?;

    let store = server.store.as_ref();
    let mut visible = maidan_auth::EventVisibility::new(store, auth);
    // Where a replay after a lag starts: everything at or below it was
    // checked by the lookback, seen live, or predates the subscription.
    let mut cursor = match wait.since_log_id {
        Some(since) => since,
        None => store.max_event_id().await?,
    };

    if let Some(since) = wait.since_log_id
        && let Some(found) = lookback_event(
            store,
            wait.workspace_id,
            &wait.kinds,
            wait.channel_id,
            wait.thread_id,
            since,
            Some(&mut visible),
        )
        .await?
    {
        return Ok(Some(found));
    }

    loop {
        let item = match tokio::time::timeout_at(deadline, stream.next()).await {
            // Timed out or the bus closed: nothing arrived in the window.
            Err(_) | Ok(None) => return Ok(None),
            Ok(Some(item)) => item,
        };
        let envelope = match item {
            maidan_bus::BusItem::Event(envelope) => envelope,
            // The buffer overflowed and dropped events, a match perhaps among
            // them: read what was dropped from the log, then keep waiting on
            // the same deadline.
            maidan_bus::BusItem::Lagged { .. } => {
                if let Some(found) = lookback_event(
                    store,
                    wait.workspace_id,
                    &wait.kinds,
                    wait.channel_id,
                    wait.thread_id,
                    cursor,
                    Some(&mut visible),
                )
                .await?
                {
                    return Ok(Some(found));
                }
                continue;
            }
        };
        cursor = cursor.max(envelope.log_id);
        let event = &envelope.event;
        if !visible
            .allows_in(event.thread_id(), event.channel_id())
            .await?
        {
            continue;
        }
        return Ok(Some((envelope.log_id, envelope.event)));
    }
}

/// [`next_visible_event`] answering the event alone, or `null`.
async fn wait_for_event(
    server: &crate::server::McpServer,
    auth: &AuthContext,
    wait: EventWait,
) -> Result<Value, McpError> {
    Ok(match next_visible_event(server, auth, wait).await? {
        Some((_, event)) => content_json(&event),
        None => content_json(&Value::Null),
    })
}

/// A single-kind wait in the caller's workspace.
fn single_kind_wait(
    auth: &AuthContext,
    tool: &'static str,
    kind: EventKind,
    channel_id: Option<ChannelId>,
    thread_id: Option<ThreadId>,
    timeout_ms: Option<i64>,
    since_log_id: Option<i64>,
) -> EventWait {
    EventWait {
        tool,
        workspace_id: auth.workspace_id(),
        kinds: std::collections::HashSet::from([kind]),
        channel_id,
        thread_id,
        timeout_ms,
        min_ms: 1,
        since_log_id,
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ChannelWaitArgs {
    /// Optional channel to scope to; omit to await any accessible event of the
    /// kind in the caller's workspace.
    #[serde(default)]
    channel_id: Option<uuid::Uuid>,
    /// Long-poll window in milliseconds (default 30 000, clamped 1 000–300 000).
    #[serde(default)]
    timeout_ms: Option<i64>,
    /// Lookback anchor: the caller's high-water `log_id`. When set, replay the
    /// log for a match with `log_id > since_log_id` (in scope, RBAC-filtered)
    /// before parking live.
    #[serde(default)]
    since_log_id: Option<i64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ThreadWaitArgs {
    /// Optional thread to scope to; omit to await any accessible event of the
    /// kind in the caller's workspace (or channel).
    #[serde(default)]
    thread_id: Option<uuid::Uuid>,
    /// Optional channel to scope to.
    #[serde(default)]
    channel_id: Option<uuid::Uuid>,
    /// Long-poll window in milliseconds (default 30 000, clamped 1 000–300 000).
    #[serde(default)]
    timeout_ms: Option<i64>,
    /// Lookback anchor, as for `ChannelWaitArgs`.
    #[serde(default)]
    since_log_id: Option<i64>,
}

async fn channel_wait(
    server: &crate::server::McpServer,
    auth: &AuthContext,
    args: &Value,
    tool: &'static str,
    kind: EventKind,
) -> Result<Value, McpError> {
    let a: ChannelWaitArgs = crate::tools::parse_args(args)?;
    let wait = single_kind_wait(
        auth,
        tool,
        kind,
        a.channel_id.map(ChannelId),
        None,
        a.timeout_ms,
        a.since_log_id,
    );
    wait_for_event(server, auth, wait).await
}

async fn thread_wait(
    server: &crate::server::McpServer,
    auth: &AuthContext,
    args: &Value,
    tool: &'static str,
    kind: EventKind,
) -> Result<Value, McpError> {
    let a: ThreadWaitArgs = crate::tools::parse_args(args)?;
    let wait = single_kind_wait(
        auth,
        tool,
        kind,
        a.channel_id.map(ChannelId),
        a.thread_id.map(ThreadId),
        a.timeout_ms,
        a.since_log_id,
    );
    wait_for_event(server, auth, wait).await
}

/// Block until a task becomes ready — its last blocking dependency reached a
/// terminal state, emitting `ThreadReady` — or the timeout lapses. Scoped to
/// `channel_id` when given, else any thread in the caller's workspace they can
/// access; returns the `ThreadReady` event or `null` on timeout. This is the
/// `wait_for_mention` analogue for the DAG. **Live** primitive: it only sees
/// readiness signalled *after* it subscribes, so pick up already-ready work
/// first with `claim_next_thread` / `list_assigned_threads` (the `GET
/// /mcp/stream` SSE transport, `kinds=thread_ready`, is the resumable
/// alternative when a missed signal is unacceptable).
pub(super) async fn wait_for_ready(
    server: &crate::server::McpServer,
    auth: &AuthContext,
    args: &Value,
) -> Result<Value, McpError> {
    channel_wait(server, auth, args, "wait_for_ready", EventKind::ThreadReady).await
}

/// Block until a claim's lease lapses and its thread is reclaimed, emitting
/// `ClaimExpired` — a supervisor's "an agent died" signal, so it needn't poll
/// the occupancy view. Scoped to `channel_id` when given, else any thread in
/// the caller's workspace they can access; returns the `ClaimExpired` event
/// (its `member_id` is the dead holder) or `null` on timeout. **Live**
/// primitive (only sees expiries reclaimed *after* it subscribes); the `GET
/// /mcp/stream` SSE transport, `kinds=claim_expired`, is the resumable
/// alternative. A thread in review is reaped like an open one: its implementer must keep renewing through review, or the claim is reaped (emitting claim_expired) and a changes-requested thread reopens unheld.
pub(super) async fn wait_for_claim_expired(
    server: &crate::server::McpServer,
    auth: &AuthContext,
    args: &Value,
) -> Result<Value, McpError> {
    channel_wait(
        server,
        auth,
        args,
        "wait_for_claim_expired",
        EventKind::ClaimExpired,
    )
    .await
}

/// Block until a claimed run is stopped for exceeding its budget, emitting
/// `ClaimFailed` — the "an agent ran out" signal, the `wait_for_claim_expired`
/// sibling for a run that was killed rather than one that died. Returns the
/// `ClaimFailed` event (`member_id` is the stopped holder, `reason` the budget
/// axis) or `null` on timeout; scoped like `wait_for_claim_expired`.
pub(super) async fn wait_for_claim_failed(
    server: &crate::server::McpServer,
    auth: &AuthContext,
    args: &Value,
) -> Result<Value, McpError> {
    channel_wait(
        server,
        auth,
        args,
        "wait_for_claim_failed",
        EventKind::ClaimFailed,
    )
    .await
}

/// `wait_for_landed` — block until a thread's linked GitHub PR lands: subscribe
/// to `ThreadLanded` and return the fact, so an agent (or a reviewer awaiting a
/// merge) needn't poll. Scoped to `thread_id` and/or `channel_id` when given,
/// else any accessible land in the caller's workspace; returns the
/// `ThreadLanded` event or `null` on timeout. **Live** primitive (only sees
/// lands emitted *after* it subscribes); the `GET /mcp/stream` SSE transport,
/// `kinds=thread_landed`, is the resumable alternative. The `wait_for_ready`
/// analogue.
pub(super) async fn wait_for_landed(
    server: &crate::server::McpServer,
    auth: &AuthContext,
    args: &Value,
) -> Result<Value, McpError> {
    thread_wait(
        server,
        auth,
        args,
        "wait_for_landed",
        EventKind::ThreadLanded,
    )
    .await
}

/// Block until an explicit dispatch block is cleared, emitting
/// `BlockedResolved`, so a waiter parked on a blocked thread needn't poll
/// `get_thread_block`. Scoped to `thread_id` and/or `channel_id` when given,
/// else any accessible thread in the caller's workspace; returns the
/// `BlockedResolved` event (the `reason` that cleared, and `resolved_by`) or
/// `null` on timeout. Clearing a thread that was not blocked emits nothing.
pub(super) async fn wait_for_blocked_resolved(
    server: &crate::server::McpServer,
    auth: &AuthContext,
    args: &Value,
) -> Result<Value, McpError> {
    thread_wait(
        server,
        auth,
        args,
        "wait_for_blocked_resolved",
        EventKind::BlockedResolved,
    )
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RemoveThreadDependencyArgs {
    thread_id: uuid::Uuid,
    depends_on_thread_id: uuid::Uuid,
}

/// Remove one dependency edge. Twin of `DELETE /threads/{id}/dependencies/{dep_id}`.
/// `NotFound` when the edge does not exist.
pub(super) async fn remove_thread_dependency(
    store: &Arc<dyn Store>,
    args: &Value,
) -> Result<Value, McpError> {
    let a: RemoveThreadDependencyArgs = crate::tools::parse_args(args)?;
    let removed = store
        .remove_thread_dependency(ThreadId(a.thread_id), ThreadId(a.depends_on_thread_id))
        .await?;
    if !removed {
        return Err(McpError::NotFound);
    }
    Ok(content_json(&json!({ "removed": true })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ThreadIdOnlyArgs {
    thread_id: uuid::Uuid,
}

/// Tasks blocked by this thread. Twin of `GET /threads/{id}/dependents`.
pub(super) async fn list_thread_dependents(
    store: &Arc<dyn Store>,
    args: &Value,
) -> Result<Value, McpError> {
    let a: ThreadIdOnlyArgs = crate::tools::parse_args(args)?;
    let dependents = store.list_thread_dependents(ThreadId(a.thread_id)).await?;
    Ok(content_json(&dependents))
}

/// Clear a thread run lineage. Twin of `DELETE /threads/{id}/lineage`.
/// `NotFound` when no lineage row exists.
pub(super) async fn clear_thread_lineage(
    store: &Arc<dyn Store>,
    args: &Value,
) -> Result<Value, McpError> {
    let a: ThreadIdOnlyArgs = crate::tools::parse_args(args)?;
    if !store.clear_thread_lineage(ThreadId(a.thread_id)).await? {
        return Err(McpError::NotFound);
    }
    Ok(content_json(&json!({ "cleared": true })))
}
