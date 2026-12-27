//! Thread handlers: create/list/get threads, thread context, and FSM
//! transitions.

use axum::body::Body;
use axum::http::{header, Response};
use axum::{extract::State, http::StatusCode, Extension, Json};
use maidan_auth::{
    capability::{
        ARTIFACT_UPLOAD, MEMBER_SELF, MESSAGE_POST, THREAD_TRANSITION, TOKEN_ADMIN, WORKSPACE_READ,
        WORKSPACE_WRITE,
    },
    AuthContext,
};
use maidan_fsm::ThreadAction;
use maidan_router::resolve_channel_context;
use maidan_types::*;
use serde_json::json;

use super::{
    cap, clamp_context_transition_limit, ensure_workspace, observe_spawn_denial, publish_stored,
    refuse_stored_bytes, requested_member, upsert_uploaded_artifact, ApiResult,
};
use crate::dto::*;
use crate::error::ApiError;
use crate::extract::{ApiJson, ApiOptionalJson, ApiPath, ApiQuery};
use crate::state::AppState;

pub async fn create_thread(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiPath(channel_id): ApiPath<uuid::Uuid>,
    ApiJson(body): ApiJson<CreateThread>,
) -> ApiResult<(StatusCode, Json<Thread>)> {
    let ctx = resolve_channel_context(state.store.as_ref(), ChannelId(channel_id)).await?;
    cap(&auth, WORKSPACE_WRITE)?;
    ensure_workspace(&auth, ctx.workspace_id)?;
    maidan_auth::ensure_channel_access(state.store.as_ref(), &auth, ctx.channel_id).await?;
    // A title that is only whitespace is a 422, not an untitled thread:
    // `None` means untitled on purpose, `Some("")` is a client bug.
    if body.title.as_deref().is_some_and(|t| t.trim().is_empty()) {
        return Err(ApiError::UnprocessableEntity(
            "title must not be blank; omit it for an untitled thread".into(),
        ));
    }
    // The thread row and its `ThreadCreated` event commit atomically
    // (transactional outbox); `publish_stored` then notifies the bus. A spawn
    // the budget refuses is recorded as `ThreadSpawnDenied` on the way to the
    // 409.
    let footprint = body
        .footprint
        .map(|footprint| footprint.validated().map_err(ApiError::BadRequest))
        .transpose()?;
    let attributes = body
        .attributes
        .map(|attributes| attributes.validated().map_err(ApiError::BadRequest))
        .transpose()?;
    let new = NewThread {
        channel_id: ChannelId(channel_id),
        parent_thread_id: body.parent_thread_id.map(ThreadId),
        title: body.title,
        description: body.description,
        created_by: Some(auth.member_id()),
    };
    let (created, superseded) = match body.supersedes.map(ThreadId) {
        None => (
            state
                .store
                .create_thread_with_footprint(new, footprint, attributes.clone(), body.priority)
                .await,
            None,
        ),
        Some(old) => {
            let supersede = supersede_for(&state, &auth, ctx.workspace_id, old).await?;
            match state
                .store
                .create_thread_superseding(
                    new,
                    footprint,
                    attributes.clone(),
                    body.priority,
                    supersede,
                )
                .await
            {
                Ok(done) => (
                    Ok((done.thread, done.created)),
                    Some((old, done.superseded, done.events)),
                ),
                Err(err) => (Err(err), None),
            }
        }
    };
    let created = match created {
        Err(err @ maidan_store::StoreError::AttributeHeld { .. }) => {
            return Err(super::disclose_holder(&state, &auth, err).await);
        }
        created => created,
    };
    let actor = Some(auth.member_id());
    let (mut t, stored) = observe_spawn_denial(&state, actor, created).await?;
    // The response carries the attributes the thread now reads with. With
    // no engine given, the workspace's default engine may have routed it,
    // so those are read back.
    t.attributes = Some(match attributes {
        Some(given) if given.engine.is_some() => given,
        given => match state.store.get_thread_attributes(t.id).await {
            Ok(stored) => stored,
            Err(err) => {
                // The thread is committed: failing the create now would
                // invite a retry that makes a second one.
                tracing::warn!(error = %err, thread = %t.id.0, "reading a new thread's attributes back failed");
                given.unwrap_or_default()
            }
        },
    });
    // A task withheld as a duplicate at creation says so in the answer, so
    // the producer is not left wondering why nobody claims it. The thread is
    // committed, so a failed read is logged, not returned.
    t.withheld = match crate::routes::task_fingerprint::withheld_as_duplicate(&state, &auth, &t)
        .await
    {
        Ok(withheld) => withheld,
        Err(err) => {
            tracing::warn!(error = ?err, thread = %t.id.0, "reading a new thread's duplicate link failed");
            None
        }
    };
    publish_stored(&state, stored).await;
    if let Some((old, result, events)) = superseded {
        publish_transition(&state, ctx.workspace_id, old, &result, events).await;
    }
    if let (Some(withheld), Some(author_id)) = (t.withheld.as_ref(), actor) {
        record_withheld_notice(&state, author_id, t.id, withheld).await;
    }
    Ok((StatusCode::CREATED, Json(t)))
}

/// Who closes `old` when a new thread supersedes it, judged as
/// `close-abandoned` judges it: `thread:transition`, access to the thread,
/// and being its producer, its claim holder or a maintainer. The store checks
/// again on the locked row that it is open and in this workspace.
async fn supersede_for(
    state: &AppState,
    auth: &AuthContext,
    workspace_id: WorkspaceId,
    old: ThreadId,
) -> ApiResult<maidan_store::store::Supersede> {
    cap(auth, THREAD_TRANSITION)?;
    let scope = maidan_auth::authorize_thread(state.store.as_ref(), auth, old).await?;
    if scope.workspace_id != workspace_id {
        return Err(ApiError::BadRequest(
            "supersedes is not a thread in this workspace".into(),
        ));
    }
    let maintainer = auth.has_capability(TOKEN_ADMIN);
    let thread = state.store.get_thread(old).await?;
    if !maintainer
        && thread.created_by != Some(auth.member_id())
        && thread.assignee_id != Some(auth.member_id())
    {
        return Err(ApiError::Forbidden(
            "only the superseded thread's producer, its claim holder, or a maintainer can supersede it"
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

/// A task withheld as a duplicate at creation says so on the thread too, so
/// whoever opens it later reads why it is never handed out (#1681). Every
/// reader of the thread sees this message, so it never names the original:
/// that is judged per viewer, and an allowed viewer reads it from
/// `withheld.thread` on the thread itself. Posted as the producer, after the
/// creation event. Best-effort: the thread is committed and the create answer
/// already carries the reason.
async fn record_withheld_notice(
    state: &AppState,
    author_id: MemberId,
    thread_id: ThreadId,
    withheld: &ThreadWithheld,
) {
    let body = format!(
        "Withheld from claims: this task has the same fingerprint as an earlier task that is still open or in review, so the work goes there. Clear the link (DELETE /threads/{}/fingerprint/duplicate-of) if this one is meant to repeat.",
        thread_id.0
    );
    match state
        .store
        .post_message_with_event(
            NewMessage {
                thread_id,
                author_id,
                body,
                metadata: json!({
                    "notice": "withheld",
                    "reason": withheld.reason,
                }),
                content: None,
            },
            None,
        )
        .await
    {
        Ok((message, stored)) => {
            publish_stored(state, stored).await;
            let uris =
                maidan_mcp::resource_updates::uris_for_message(state.store.as_ref(), message.id)
                    .await;
            state.mcp.publish_resource_uris(uris).await;
        }
        Err(err) => {
            tracing::warn!(error = %err, %thread_id, "withheld notice was not posted on the thread");
        }
    }
}

pub async fn list_threads(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiPath(channel_id): ApiPath<uuid::Uuid>,
    ApiQuery(q): ApiQuery<ListThreadsQuery>,
) -> ApiResult<Json<Vec<Thread>>> {
    let ctx = resolve_channel_context(state.store.as_ref(), ChannelId(channel_id)).await?;
    cap(&auth, WORKSPACE_READ)?;
    ensure_workspace(&auth, ctx.workspace_id)?;
    maidan_auth::ensure_channel_access(state.store.as_ref(), &auth, ctx.channel_id).await?;
    // Keyset-paginated (was unbounded). Default 100, clamp 1..=500.
    let limit = q.limit.unwrap_or(100).clamp(1, 500);
    let after = q.cursor.map(ThreadId);
    let newest_first = match q.order.as_deref() {
        None | Some("oldest") => false,
        Some("newest") => true,
        Some(other) => {
            return Err(ApiError::BadRequest(format!(
                "order must be \"oldest\" or \"newest\", not {other:?}"
            )));
        }
    };
    let status = match q.status.as_deref() {
        None => None,
        Some(raw) => Some(maidan_types::DeclaredStatus::parse(raw).ok_or_else(|| {
            ApiError::BadRequest(format!("status {raw:?} is not a declared status"))
        })?),
    };
    let mut threads = state
        .store
        .page_threads_for_channel(
            ChannelId(channel_id),
            maidan_store::store::ThreadPageQuery {
                after,
                limit,
                newest_first,
                since: q.since,
                result_kind: q.result_kind,
                status,
            },
        )
        .await?;
    // The board marks a blocked card from `Thread.block`, which the store's
    // thread rows leave unset: attach blocks for exactly this page's threads.
    // Reading the channel's whole block list here grew with the channel;
    // the page is already keyset-bounded, so the block read is too.
    let thread_ids: Vec<ThreadId> = threads.iter().map(|t| t.id).collect();
    let blocks = state.store.list_blocks_for_threads(&thread_ids).await?;
    if !blocks.is_empty() {
        let by_thread: std::collections::HashMap<ThreadId, ThreadBlock> =
            blocks.into_iter().map(|b| (b.thread_id, b)).collect();
        for thread in &mut threads {
            thread.block = by_thread.get(&thread.id).cloned();
        }
    }
    // The board's status chip reads `Thread.status`, likewise unset on the
    // row: attach the channel's active declarations in one read.
    let statuses = state
        .store
        .list_thread_statuses_for_channel(ChannelId(channel_id))
        .await?;
    if !statuses.is_empty() {
        let by_thread: std::collections::HashMap<ThreadId, ThreadStatusDeclaration> =
            statuses.into_iter().map(|s| (s.thread_id, s)).collect();
        for thread in &mut threads {
            thread.status = by_thread.get(&thread.id).cloned();
        }
    }
    // After the declarations: a holder that said it is waiting is not stalled.
    crate::stall::mark(threads.iter_mut(), state.stall_threshold);
    crate::human_wait::mark(threads.iter_mut());
    Ok(Json(threads))
}

/// Find a workspace's threads by their task attributes: `attr.linear_issue`,
/// `attr.engine` and the rest of the attribute fields as equality filters,
/// with `engine`, `tier` and `lane` also accepted bare, and
/// `ref.<relation>=<thread id>` for the threads holding that reference to
/// the named thread. The workspace is
/// the caller's own — `ensure_workspace` refuses any other, so a foreign
/// id narrows nothing and widens nothing — and the store filters to the
/// threads the caller may read. Returned threads carry their attributes.
/// `workspace:read`.
pub async fn list_workspace_threads(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiPath(id): ApiPath<uuid::Uuid>,
    ApiQuery(q): ApiQuery<FindThreadsQuery>,
    ApiQuery(params): ApiQuery<std::collections::BTreeMap<String, String>>,
) -> ApiResult<Json<Vec<Thread>>> {
    cap(&auth, WORKSPACE_READ)?;
    let workspace_id = WorkspaceId(id);
    ensure_workspace(&auth, workspace_id)?;
    // The bare shorthands feed the same filter as their `attr.` spellings;
    // the `attr.` pairs come later, so on a repeat the `attr.` value wins.
    let mut pairs: Vec<(String, String)> = Vec::new();
    for (key, value) in [("engine", q.engine), ("tier", q.tier), ("lane", q.lane)] {
        if let Some(value) = value {
            pairs.push((key.to_string(), value));
        }
    }
    for (key, value) in &params {
        if let Some(field) = key.strip_prefix("attr.") {
            pairs.push((field.to_string(), value.clone()));
        } else if key.starts_with("ref.") {
            pairs.push((key.clone(), value.clone()));
        } else if !matches!(
            key.as_str(),
            "limit" | "cursor" | "order" | "engine" | "tier" | "lane"
        ) {
            return Err(ApiError::BadRequest(format!(
                "unknown query parameter {key:?}"
            )));
        }
    }
    let filter = maidan_store::store::ThreadAttributeFilter::from_pairs(pairs)
        .map_err(ApiError::BadRequest)?;
    // Keyset-paginated like the channel list. Default 100, clamp 1..=500.
    let limit = q.limit.unwrap_or(100).clamp(1, 500);
    let newest_first = match q.order.as_deref() {
        None | Some("oldest") => false,
        Some("newest") => true,
        Some(other) => {
            return Err(ApiError::BadRequest(format!(
                "order must be \"oldest\" or \"newest\", not {other:?}"
            )));
        }
    };
    let threads = state
        .store
        .find_threads_for_workspace(
            workspace_id,
            maidan_store::store::WorkspaceThreadSearch {
                filter,
                after: q.cursor.map(ThreadId),
                limit,
                newest_first,
                reader_id: auth.member_id(),
            },
        )
        .await?;
    Ok(Json(threads))
}

/// A channel's threads ordered by last activity — most-recently bumped first. A
/// post bumps its thread's `updated_at`, floating it here. Not keyset-paginated
/// (the sort key is mutable); a `limit` caps it.
pub async fn list_recently_active_threads(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiPath(channel_id): ApiPath<uuid::Uuid>,
    ApiQuery(q): ApiQuery<ListThreadsQuery>,
) -> ApiResult<Json<Vec<Thread>>> {
    let ctx = resolve_channel_context(state.store.as_ref(), ChannelId(channel_id)).await?;
    cap(&auth, WORKSPACE_READ)?;
    ensure_workspace(&auth, ctx.workspace_id)?;
    maidan_auth::ensure_channel_access(state.store.as_ref(), &auth, ctx.channel_id).await?;
    let limit = q.limit.unwrap_or(50).clamp(1, 500);
    Ok(Json(
        state
            .store
            .list_recently_active_threads(ChannelId(channel_id), limit)
            .await?,
    ))
}

pub async fn get_thread(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiPath(id): ApiPath<uuid::Uuid>,
) -> ApiResult<Json<Thread>> {
    let thread = state.store.get_thread(ThreadId(id)).await?;
    cap(&auth, WORKSPACE_READ)?;
    // Thread-scoped access (DM-participant-aware for `__dm__`), not
    // channel-scoped — the generic route must not expose a DM thread to a
    // non-participant. `ensure_thread_access` resolves + workspace-checks the
    // thread, so the prior `resolve_thread_context` + `ensure_workspace` was a
    // redundant fetch.
    maidan_auth::ensure_thread_access(state.store.as_ref(), &auth, ThreadId(id)).await?;
    // Thread-detail views read `Thread.status` too, same as the list path:
    // attach the thread's active declaration when one exists.
    let mut thread = thread;
    thread.status = state.store.get_thread_status(ThreadId(id)).await?;
    thread.attributes = Some(state.store.get_thread_attributes(ThreadId(id)).await?);
    thread.notices = state
        .store
        .list_thread_notices(ThreadId(id), maidan_types::THREAD_NOTICE_LIMIT)
        .await?;
    thread.ci = state.store.list_thread_pull_ci(ThreadId(id)).await?;
    thread.plan_state = state.store.get_plan_state(ThreadId(id)).await?;
    thread.checkpoint = state.store.get_claim_checkpoint(ThreadId(id)).await?;
    thread.question = state.store.get_thread_question(ThreadId(id)).await?;
    thread.withheld =
        crate::routes::task_fingerprint::withheld_as_duplicate(&state, &auth, &thread).await?;
    crate::stall::mark(std::iter::once(&mut thread), state.stall_threshold);
    crate::human_wait::mark(std::iter::once(&mut thread));
    Ok(Json(thread))
}

fn context_limits(q: &ThreadContextQuery) -> crate::thread_context::ThreadContextLimits {
    crate::thread_context::ThreadContextLimits {
        message_limit: if q.message_limit > 0 {
            q.message_limit
        } else {
            100
        },
        transition_limit: clamp_context_transition_limit(q.transition_limit),
        message_cursor: q.message_cursor.map(MessageId),
        include_edits: q.include_edits,
        include_glossary: q.include_glossary,
        as_of: q.as_of,
        token_budget: q.token_budget,
        include_parent_grounding: q.include_parent_grounding,
        include_accepted_decisions: q.include_accepted_decisions,
        max_bytes: q.max_bytes,
    }
}

fn json_body(bytes: Vec<u8>) -> Result<Response<Body>, ApiError> {
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(bytes))
        .map_err(|e| ApiError::Internal(format!("context response: {e}")))
}

pub async fn get_thread_context(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiPath(id): ApiPath<uuid::Uuid>,
    ApiQuery(q): ApiQuery<ThreadContextQuery>,
) -> ApiResult<Response<Body>> {
    let thread_id = ThreadId(id);
    cap(&auth, WORKSPACE_READ)?;
    // Drop the redundant `resolve_thread_context` + `ensure_workspace`;
    // `ensure_thread_access` already resolves + workspace-checks the thread.
    maidan_auth::ensure_thread_access(state.store.as_ref(), &auth, thread_id).await?;
    let limits = context_limits(&q);
    let packed =
        crate::thread_context::build_thread_context(state.store.as_ref(), thread_id, limits)
            .await?;
    let want_delta = q.delta || q.since_prefix_sha.is_some();
    let bytes = if want_delta {
        let full = if limits.message_cursor.is_some() {
            let mut unpaged = limits;
            unpaged.message_cursor = None;
            crate::thread_context::build_thread_context(state.store.as_ref(), thread_id, unpaged)
                .await?
        } else {
            packed.clone()
        };
        let delta = frame_delta(
            &full,
            &packed,
            q.since_prefix_sha.as_deref(),
            limits.message_cursor,
        );
        if q.split {
            let (prefix, tail) = delta
                .parts()
                .map_err(|e| ApiError::Internal(format!("split context: {e}")))?;
            SplitContext::from_parts(delta.prefix_sha256, delta.prefix_bytes, prefix, tail)
                .canonical_bytes()
                .map_err(|e| ApiError::Internal(format!("split context: {e}")))?
        } else {
            delta
                .canonical_bytes()
                .map_err(|e| ApiError::Internal(format!("delta context: {e}")))?
        }
    } else if q.split {
        let prefix = packed
            .prefix_json()
            .map_err(|e| ApiError::Internal(format!("split context: {e}")))?;
        let tail = packed
            .tail_json()
            .map_err(|e| ApiError::Internal(format!("split context: {e}")))?;
        SplitContext::from_parts(
            packed.tail.prefix_sha256.clone(),
            packed.tail.prefix_bytes,
            prefix,
            tail,
        )
        .canonical_bytes()
        .map_err(|e| ApiError::Internal(format!("split context: {e}")))?
    } else {
        packed
            .canonical_bytes()
            .map_err(|e| ApiError::Internal(format!("context pack: {e}")))?
    };
    json_body(bytes)
}

/// `POST /threads/:id/context/snapshot` — freeze the assembled context pack
/// (live or `as_of`) into the content-addressed artifact store: a
/// tamper-evident record of exactly what the agent was handed. Deduped by
/// sha256 (identical packs share a blob) and guarded by a per-workspace ref.
/// Re-ask can later attach the snapshot by its sha. Gated `artifact:upload` +
/// thread access.
pub async fn snapshot_thread_context(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiPath(id): ApiPath<uuid::Uuid>,
    ApiQuery(q): ApiQuery<ThreadContextQuery>,
) -> ApiResult<(StatusCode, Json<Artifact>)> {
    let thread_id = ThreadId(id);
    cap(&auth, ARTIFACT_UPLOAD)?;
    // Drop the redundant `resolve_thread_context` + `ensure_workspace`;
    // `ensure_thread_access` already resolves + workspace-checks the thread.
    maidan_auth::ensure_thread_access(state.store.as_ref(), &auth, thread_id).await?;
    let packed = crate::thread_context::build_thread_context(
        state.store.as_ref(),
        thread_id,
        crate::thread_context::ThreadContextLimits {
            message_limit: if q.message_limit > 0 {
                q.message_limit
            } else {
                100
            },
            transition_limit: clamp_context_transition_limit(q.transition_limit),
            message_cursor: q.message_cursor.map(MessageId),
            include_edits: q.include_edits,
            include_glossary: q.include_glossary,
            as_of: q.as_of,
            token_budget: q.token_budget,
            include_parent_grounding: q.include_parent_grounding,
            include_accepted_decisions: q.include_accepted_decisions,
            max_bytes: q.max_bytes,
        },
    )
    .await?;
    let body: axum::body::Bytes = serde_json::to_vec(&packed)
        .map_err(|e| ApiError::Internal(format!("serialize context snapshot: {e}")))?
        .into();
    let size_bytes = body.len() as i64;
    // Refused before the bytes are written, so a refusal stores nothing.
    refuse_stored_bytes(&state, &auth)?;
    let sha = state.artifacts.put(body.clone()).await?;
    // Same atomic upsert + per-workspace ref + `ArtifactUpserted` event as a
    // normal upload.
    let (artifact, stored) = upsert_uploaded_artifact(
        &state,
        &auth,
        NewArtifact {
            sha256: sha.to_string(),
            size_bytes,
            mime_type: Some("application/json".to_string()),
            filename: None,
            kind: ArtifactKind::ContextSnapshot,
            uploaded_by: Some(auth.member_id()),
        },
    )
    .await?;
    // A last-reference erase may have reaped the bytes between the put and the row.
    maidan_artifacts::restore_if_reaped(state.artifacts.as_ref(), &sha, body).await?;
    publish_stored(&state, stored).await;
    Ok((StatusCode::CREATED, Json(artifact)))
}

/// `GET /threads/:id/tool-transcript` — the thread's tool-call transcript:
/// every `ToolUse` block correlated with its `ToolResult` by id. A token-lean
/// projection that drops text/code blocks and message bodies.
pub async fn get_tool_transcript(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiPath(id): ApiPath<uuid::Uuid>,
    ApiQuery(q): ApiQuery<ToolTranscriptQuery>,
) -> ApiResult<Json<ToolTranscript>> {
    let thread_id = ThreadId(id);
    cap(&auth, WORKSPACE_READ)?;
    // Drop the redundant `resolve_thread_context` + `ensure_workspace`;
    // `ensure_thread_access` already resolves + workspace-checks the thread.
    maidan_auth::ensure_thread_access(state.store.as_ref(), &auth, thread_id).await?;
    let limit = q.limit.unwrap_or(200).clamp(1, 500);
    let messages = state.store.list_messages(thread_id, limit).await?;
    Ok(Json(tool_transcript(thread_id, &messages)))
}

/// Same record as the MCP path: the refusal text, on the thread, so `/ui`
/// can show it, and the same resource update for MCP subscribers. Best-effort.
async fn record_close_refusal(
    state: &AppState,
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
    match state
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
        .await
    {
        Ok((message, stored)) => {
            publish_stored(state, stored).await;
            // The handler is about to return the refusal, so the success path
            // that notifies MCP resource subscribers will not run. The notice
            // is still a new message on the thread.
            let uris =
                maidan_mcp::resource_updates::uris_for_message(state.store.as_ref(), message.id)
                    .await;
            state.mcp.publish_resource_uris(uris).await;
        }
        Err(note_err) => {
            tracing::warn!(error = %note_err, %thread_id, "close refusal was not recorded on the thread");
        }
    }
}

pub async fn transition_thread(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiPath(id): ApiPath<uuid::Uuid>,
    ApiJson(body): ApiJson<TransitionThread>,
) -> ApiResult<Json<Thread>> {
    cap(&auth, THREAD_TRANSITION)?;
    // An unknown action never reaches here: `TransitionAction` fails
    // deserialization and the extractor answers 400. `request_changes` is a
    // review decision, not one of these three.
    let action = match body.action {
        TransitionAction::StartReview => ThreadAction::StartReview,
        TransitionAction::Close => ThreadAction::Close,
        TransitionAction::Archive => ThreadAction::Archive,
    };
    let thread_id = ThreadId(id);
    // One fetch resolves scope + authorizes (was resolve + ws + access).
    let ctx = maidan_auth::authorize_thread(state.store.as_ref(), &auth, thread_id).await?;
    let (result, stored) = match state
        .store
        .transition_thread_with_event(thread_id, auth.member_id(), action)
        .await
    {
        Ok(pair) => pair,
        Err(err) => {
            if action == ThreadAction::Close {
                record_close_refusal(&state, auth.member_id(), thread_id, &err).await;
            }
            return Err(err.into());
        }
    };
    publish_transition(&state, ctx.workspace_id, thread_id, &result, stored).await;
    Ok(Json(result.thread))
}

/// Everything a committed transition owes its watchers: its stored events,
/// a `ThreadReady` for each dependent it unblocked, and MCP resource updates.
async fn publish_transition(
    state: &AppState,
    workspace_id: WorkspaceId,
    thread_id: ThreadId,
    result: &ThreadTransitionResult,
    stored: Vec<StoredEvent>,
) {
    for event in stored {
        super::publish_stored(state, event).await;
    }
    // Entering a terminal state can unblock dependents. Push a `ThreadReady`
    // for each task that just became ready, so an agent waiting on the DAG
    // needn't poll `dependencies_satisfied`. Derived + best-effort: a failed
    // emit doesn't undo the committed transition (readiness stays queryable),
    // so a store error here is logged, not surfaced.
    if !result.from_state.is_terminal() && result.to_state.is_terminal() {
        match state.store.newly_ready_dependents(thread_id).await {
            Ok(ready) => {
                for dep in ready {
                    super::publish(
                        state,
                        Event::ThreadReady {
                            occurred_at: chrono::Utc::now(),
                            workspace_id,
                            channel_id: dep.channel_id,
                            thread_id: dep.id,
                            thread: dep,
                        },
                    )
                    .await;
                }
            }
            Err(err) => {
                tracing::warn!(error = %err, "thread_ready: newly_ready_dependents failed");
            }
        }
    }
    let uris =
        maidan_mcp::resource_updates::uris_for_thread_transition(state.store.as_ref(), thread_id)
            .await;
    state.mcp.publish_resource_uris(uris).await;
}

/// `POST /threads/{id}/close-abandoned`: close a thread that will not land,
/// as a duplicate, abandoned, or superseded. Allowed for the thread's
/// producer, its claim holder, or a maintainer; audited. A thread with a
/// result keeps every landing gate; one with no result skips the review
/// gates.
pub async fn close_abandoned_thread(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiPath(id): ApiPath<uuid::Uuid>,
    ApiJson(body): ApiJson<CloseAbandonedThread>,
) -> ApiResult<Json<Thread>> {
    cap(&auth, THREAD_TRANSITION)?;
    let thread_id = ThreadId(id);
    let ctx = maidan_auth::authorize_thread(state.store.as_ref(), &auth, thread_id).await?;
    let maintainer = auth.has_capability(TOKEN_ADMIN);
    let thread = state.store.get_thread(thread_id).await?;
    if !maintainer
        && thread.created_by != Some(auth.member_id())
        && thread.assignee_id != Some(auth.member_id())
    {
        return Err(ApiError::Forbidden(
            "only the thread's producer, its claim holder, or a maintainer can close it as abandoned"
                .into(),
        ));
    }
    let close = CloseAbandoned {
        reason: body.reason,
        duplicate_of: body.duplicate_of.map(ThreadId),
    };
    let audit = NewAuditEvent {
        scope: AuditScope::Workspace(ctx.workspace_id),
        actor_id: Some(auth.actor_id()),
        action: "thread.close_abandoned".into(),
        target_kind: Some("thread".into()),
        target_id: Some(thread_id.0),
        metadata: json!({}),
    };
    let (result, stored) = state
        .store
        .close_abandoned_thread(thread_id, auth.member_id(), maintainer, &close, audit)
        .await?;
    publish_transition(&state, ctx.workspace_id, thread_id, &result, stored).await;
    Ok(Json(result.thread))
}

/// Set (upsert) a task's structured result. `thread:transition` + thread access
/// — producing a task's output is managing the task. Emits a `ThreadResultSet`
/// event so waiters (a parent task, `wait_for_result`) can react.
pub async fn set_thread_result(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiPath(id): ApiPath<uuid::Uuid>,
    ApiJson(body): ApiJson<SetThreadResult>,
) -> ApiResult<Json<ThreadResult>> {
    cap(&auth, THREAD_TRANSITION)?;
    let thread_id = ThreadId(id);
    // One fetch resolves scope + authorizes (was resolve + ws + access).
    let ctx = maidan_auth::authorize_thread(state.store.as_ref(), &auth, thread_id).await?;
    if let Some(reason) = maidan_types::unroutable_waiter_result(&body.result) {
        return Err(ApiError::BadRequest(reason));
    }
    // The envelope is well formed; what it asks for is what this server's
    // GitHub token cannot do, so a 422, said now rather than when the push
    // fails with nobody waiting on the answer.
    if state.mcp.refuses_workflow_paths()
        && let Some(reason) = maidan_types::workflow_paths_refusal(&body.result)
    {
        return Err(ApiError::UnprocessableEntity(reason));
    }
    let result = state
        .store
        .set_thread_result(
            thread_id,
            auth.member_id(),
            maidan_types::ClaimLeaseId(body.claim_lease_id),
            &body.result,
        )
        .await?;
    // Arm the close-gate on the write path so a PUT is immediately visible on
    // review-status (the bus consumer in 383.2 is every-replica / replay; tests
    // and a single replica must not race).
    match state
        .store
        .apply_critical_review_decision(thread_id, auth.member_id(), &body.result)
        .await
    {
        Ok(Some(submission)) => {
            for stored in submission.events() {
                super::publish_stored(&state, stored.clone()).await;
            }
        }
        Ok(None) => {}
        Err(err) => tracing::warn!(
            error = %err,
            %thread_id,
            "critical review adapter failed; result is stored"
        ),
    }
    // Home the producer's `run_id` as `parent_run_id` when present. Best-effort
    // — a lineage hiccup must not undo a stored result.
    if let Some(run_id) = run_id_from_payload(&body.result)
        && let Err(err) = state.store.set_thread_lineage(thread_id, run_id).await
    {
        tracing::warn!(
            error = %err,
            %thread_id,
            "lineage home from result failed; result is stored"
        );
    }
    super::publish(
        &state,
        Event::ThreadResultSet {
            occurred_at: chrono::Utc::now(),
            workspace_id: ctx.workspace_id,
            channel_id: ctx.channel_id,
            thread_id,
            produced_by: auth.member_id(),
        },
    )
    .await;
    Ok(Json(result))
}

/// A task's structured result, or `404` if none has been produced.
/// `workspace:read` + thread access.
pub async fn get_thread_result(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiPath(id): ApiPath<uuid::Uuid>,
) -> ApiResult<Json<ThreadResultView>> {
    cap(&auth, WORKSPACE_READ)?;
    let thread_id = ThreadId(id);
    // `ensure_thread_access` already resolves + workspace-checks the thread;
    // the prior `resolve_thread_context` + `ensure_workspace` was a redundant
    // second fetch (this handler doesn't use the resolved context).
    maidan_auth::ensure_thread_access(state.store.as_ref(), &auth, thread_id).await?;
    let Some(result) = state.store.get_thread_result(thread_id).await? else {
        return Err(ApiError::NotFound);
    };
    let deliveries = state.store.list_result_deliveries(thread_id).await?;
    Ok(Json(ThreadResultView::new(result, deliveries)))
}

/// Per-target delivery status for this thread's result. `workspace:read` +
/// thread access. Empty is 200 `[]` — delivered nowhere is a valid, supported
/// outcome.
pub async fn list_thread_deliveries(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiPath(id): ApiPath<uuid::Uuid>,
) -> ApiResult<Json<Vec<ResultDelivery>>> {
    cap(&auth, WORKSPACE_READ)?;
    let thread_id = ThreadId(id);
    maidan_auth::ensure_thread_access(state.store.as_ref(), &auth, thread_id).await?;
    Ok(Json(state.store.list_result_deliveries(thread_id).await?))
}

/// List a thread's state transitions, oldest first.
///
/// The transition rows are the canonical record of who moved a thread and
/// when; until this route they were write-only, so no surface could show
/// that record (an approval card could not name who requested the review).
pub async fn list_thread_transitions(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiPath(id): ApiPath<uuid::Uuid>,
    ApiQuery(q): ApiQuery<ThreadTransitionsQuery>,
) -> ApiResult<Json<Vec<ThreadTransition>>> {
    cap(&auth, WORKSPACE_READ)?;
    let thread_id = ThreadId(id);
    maidan_auth::ensure_thread_access(state.store.as_ref(), &auth, thread_id).await?;
    let limit = q.limit.unwrap_or(100).clamp(1, 500);
    Ok(Json(
        state
            .store
            .list_thread_transitions(thread_id, limit)
            .await?,
    ))
}

/// Re-enqueue a delivery onto the outbox. `workspace:write` + thread access.
/// Re-checks the allowlist: an unblessed target stays skipped (status is not
/// policy). An unroutable row is 400 — nothing to send to.
pub async fn replay_thread_delivery(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiPath((id, did)): ApiPath<(uuid::Uuid, uuid::Uuid)>,
) -> ApiResult<Json<ResultDelivery>> {
    cap(&auth, WORKSPACE_WRITE)?;
    let thread_id = ThreadId(id);
    let delivery_id = ResultDeliveryId(did);
    let ctx = maidan_auth::authorize_thread(state.store.as_ref(), &auth, thread_id).await?;
    let row = state
        .store
        .get_result_delivery_by_id(thread_id, delivery_id)
        .await?
        .ok_or(ApiError::NotFound)?;
    let body = match row.target() {
        Some(ref target) => {
            crate::result_delivery::current_delivery_body(&state, thread_id, target)
                .await
                .unwrap_or_default()
        }
        None => String::new(),
    };
    match maidan_store::replay_result_delivery(
        state.store.as_ref(),
        ctx.workspace_id,
        thread_id,
        delivery_id,
        body,
    )
    .await?
    {
        None => Err(ApiError::NotFound),
        Some(maidan_store::ResultDeliveryReplay::Unroutable(_)) => Err(ApiError::BadRequest(
            "this target cannot be delivered — the surface is unknown or unusable".into(),
        )),
        Some(maidan_store::ResultDeliveryReplay::Skipped(row, event)) => {
            if let Some(event) = event {
                super::publish_stored(&state, *event).await;
            }
            let actor_id = Some(auth.member_id());
            crate::result_delivery::audit_replay(&state, ctx.workspace_id, actor_id, &row).await;
            Ok(Json(row))
        }
        Some(maidan_store::ResultDeliveryReplay::Enqueued(row)) => {
            let actor_id = Some(auth.member_id());
            crate::result_delivery::audit_replay(&state, ctx.workspace_id, actor_id, &row).await;
            Ok(Json(row))
        }
    }
}

/// Set (upsert) a thread's persisted steer — durable steering guidance from the
/// owner/supervisor that survives claims and handoffs. Governance, so
/// `thread:transition` + thread access. `steered_by` is the caller.
pub async fn set_thread_steer(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiPath(id): ApiPath<uuid::Uuid>,
    ApiJson(body): ApiJson<SetThreadSteer>,
) -> ApiResult<Json<ThreadSteer>> {
    cap(&auth, THREAD_TRANSITION)?;
    let thread_id = ThreadId(id);
    maidan_auth::ensure_thread_access(state.store.as_ref(), &auth, thread_id).await?;
    let steer = state
        .store
        .set_thread_steer(thread_id, auth.member_id(), &body.steer)
        .await?;
    Ok(Json(steer))
}

/// A thread's current steer, or `404` if none is set. Any member with thread
/// access reads it — a resuming/newly-assigned agent follows the current steer.
pub async fn get_thread_steer(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiPath(id): ApiPath<uuid::Uuid>,
) -> ApiResult<Json<ThreadSteer>> {
    cap(&auth, WORKSPACE_READ)?;
    let thread_id = ThreadId(id);
    maidan_auth::ensure_thread_access(state.store.as_ref(), &auth, thread_id).await?;
    match state.store.get_thread_steer(thread_id).await? {
        Some(steer) => Ok(Json(steer)),
        None => Err(ApiError::NotFound),
    }
}

/// Home a producer's `run_id` on a thread as `parent_run_id`.
/// `thread:transition` + thread access — lineage is task metadata. Empty /
/// whitespace / over-long → 400. The value is the producer's string, not a
/// minted id.
pub async fn set_thread_lineage(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiPath(id): ApiPath<uuid::Uuid>,
    ApiJson(body): ApiJson<SetThreadLineage>,
) -> ApiResult<Json<ThreadLineage>> {
    cap(&auth, THREAD_TRANSITION)?;
    let thread_id = ThreadId(id);
    maidan_auth::ensure_thread_access(state.store.as_ref(), &auth, thread_id).await?;
    let lineage = state
        .store
        .set_thread_lineage(thread_id, &body.parent_run_id)
        .await?;
    Ok(Json(lineage))
}

/// A thread's run lineage, or `404` until one is set. `workspace:read` + thread
/// access.
pub async fn get_thread_lineage(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiPath(id): ApiPath<uuid::Uuid>,
) -> ApiResult<Json<ThreadLineage>> {
    cap(&auth, WORKSPACE_READ)?;
    let thread_id = ThreadId(id);
    maidan_auth::ensure_thread_access(state.store.as_ref(), &auth, thread_id).await?;
    match state.store.get_thread_lineage(thread_id).await? {
        Some(lineage) => Ok(Json(lineage)),
        None => Err(ApiError::NotFound),
    }
}

/// Clear a thread's run lineage. `thread:transition` + thread access. `204`
/// when a row existed; `404` when none.
pub async fn clear_thread_lineage(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiPath(id): ApiPath<uuid::Uuid>,
) -> ApiResult<StatusCode> {
    cap(&auth, THREAD_TRANSITION)?;
    let thread_id = ThreadId(id);
    maidan_auth::ensure_thread_access(state.store.as_ref(), &auth, thread_id).await?;
    if state.store.clear_thread_lineage(thread_id).await? {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError::NotFound)
    }
}

/// A parent thread's child threads, collapsed with a message count each. Lets a
/// threaded view show "N replies" per child without loading each child's
/// messages. `workspace:read` + thread access.
pub async fn list_child_threads(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiPath(id): ApiPath<uuid::Uuid>,
) -> ApiResult<Json<Vec<ChildThreadSummary>>> {
    cap(&auth, WORKSPACE_READ)?;
    let thread_id = ThreadId(id);
    maidan_auth::ensure_thread_access(state.store.as_ref(), &auth, thread_id).await?;
    Ok(Json(state.store.child_thread_summaries(thread_id).await?))
}

/// Mute a thread for the caller. The notification router then suppresses this
/// thread's notifications for the caller. Personal to the caller
/// (`auth.member_id`); `workspace:read` + thread access. Idempotent.
pub async fn mute_thread(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiPath(id): ApiPath<uuid::Uuid>,
) -> ApiResult<StatusCode> {
    cap(&auth, MEMBER_SELF)?;
    let thread_id = ThreadId(id);
    maidan_auth::ensure_thread_access(state.store.as_ref(), &auth, thread_id).await?;
    state.store.mute_thread(auth.member_id(), thread_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Unmute a thread for the caller. `404` if it was not muted.
pub async fn unmute_thread(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiPath(id): ApiPath<uuid::Uuid>,
) -> ApiResult<StatusCode> {
    cap(&auth, MEMBER_SELF)?;
    let thread_id = ThreadId(id);
    maidan_auth::ensure_thread_access(state.store.as_ref(), &auth, thread_id).await?;
    if state
        .store
        .unmute_thread(auth.member_id(), thread_id)
        .await?
    {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError::NotFound)
    }
}

/// Replace a thread's whole budget envelope. Governance, so `thread:transition`
/// plus thread access; accumulated usage is preserved.
///
/// A `PUT` replaces, so every dimension it does not name becomes "no cap" — and
/// a dimension with no cap never binds. That made `{max_tokens}`, sent to raise
/// one limit, silently remove the other three: a run that should have been
/// stopped, and was not.
///
/// The body is read as a [`BudgetPatch`] purely so a missing dimension can be
/// told from an explicit `null`. Omitting one is a `400` that **names** it;
/// `null` still means "no cap on this dimension". Use `PATCH` to change one
/// dimension without restating the rest.
pub async fn set_thread_budget(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiPath(id): ApiPath<uuid::Uuid>,
    ApiJson(body): ApiJson<BudgetPatch>,
) -> ApiResult<Json<ThreadBudget>> {
    cap(&auth, THREAD_TRANSITION)?;
    let thread_id = ThreadId(id);
    maidan_auth::ensure_thread_access(state.store.as_ref(), &auth, thread_id).await?;
    let missing = body.missing_dimensions();
    if !missing.is_empty() {
        return Err(ApiError::BadRequest(format!(
            "a budget replace must state every dimension; missing: {}. \
             Send null to leave one uncapped, or PATCH to change only some.",
            missing.join(", ")
        )));
    }
    let limits = body.apply(BudgetLimits::default());
    let budget = state.store.set_thread_budget(thread_id, limits).await?;
    Ok(Json(budget))
}

/// Change only the budget dimensions the body names.
///
/// Absent leaves a dimension alone; an explicit `null` clears its cap. So
/// widening the envelope always requires saying so, and raising one limit no
/// longer needs the caller to restate the others — which also avoids the
/// read-modify-write race a total replace would force on two orchestrators
/// adjusting different dimensions.
pub async fn patch_thread_budget(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiPath(id): ApiPath<uuid::Uuid>,
    ApiJson(patch): ApiJson<BudgetPatch>,
) -> ApiResult<Json<ThreadBudget>> {
    cap(&auth, THREAD_TRANSITION)?;
    let thread_id = ThreadId(id);
    maidan_auth::ensure_thread_access(state.store.as_ref(), &auth, thread_id).await?;
    let budget = state.store.patch_thread_budget(thread_id, patch).await?;
    Ok(Json(budget))
}

/// A thread's budget, or `404` until one is set / usage is first reported.
/// `workspace:read` + thread access.
pub async fn get_thread_budget(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiPath(id): ApiPath<uuid::Uuid>,
) -> ApiResult<Json<ThreadBudget>> {
    cap(&auth, WORKSPACE_READ)?;
    let thread_id = ThreadId(id);
    maidan_auth::ensure_thread_access(state.store.as_ref(), &auth, thread_id).await?;
    match state.store.get_thread_budget(thread_id).await? {
        Some(budget) => Ok(Json(budget)),
        None => Err(ApiError::NotFound),
    }
}

/// Record one retry-safe, claim-fenced usage heartbeat. The reporter is the
/// caller; the payer is the thread's workspace. A binding cap atomically releases the
/// claim, emits `ClaimFailed`, and records the DLQ entry.
pub async fn report_thread_usage(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiPath(id): ApiPath<uuid::Uuid>,
    ApiJson(body): ApiJson<AccountedUsageRequest>,
) -> ApiResult<Json<UsageLedgerEntry>> {
    cap(&auth, THREAD_TRANSITION)?;
    let thread_id = ThreadId(id);
    maidan_auth::ensure_thread_access(state.store.as_ref(), &auth, thread_id).await?;
    let reporter = auth.member_id();
    let (report, stored) = match state
        .store
        .report_accounted_usage(&body.into_new(thread_id, reporter))
        .await
    {
        Ok(reported) => reported,
        Err(err) => {
            // A refusal says why only in the response body, which the
            // reporter may never log: on 2026-12-12 a seat's 409s could not
            // be read from the server's log. Store-made text with ids only.
            if matches!(
                err,
                maidan_store::StoreError::Conflict(_) | maidan_store::StoreError::ClaimLost(_)
            ) {
                tracing::info!(
                    thread_id = %thread_id.0,
                    reporter = %reporter.0,
                    reason = %err,
                    "usage report refused"
                );
            }
            return Err(err.into());
        }
    };
    for stored in stored {
        publish_stored(&state, stored).await;
    }
    Ok(Json(report))
}

pub async fn assign_thread(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiPath(id): ApiPath<uuid::Uuid>,
    ApiJson(body): ApiJson<AssignThread>,
) -> ApiResult<Json<Thread>> {
    cap(&auth, THREAD_TRANSITION)?;
    let thread_id = ThreadId(id);
    // `ensure_thread_access` already resolves + workspace-checks the thread;
    // the prior `resolve_thread_context` + `ensure_workspace` was a redundant
    // second fetch (this handler doesn't use the resolved context).
    maidan_auth::ensure_thread_access(state.store.as_ref(), &auth, thread_id).await?;
    let (thread, stored) = state
        .store
        .assign_thread_with_event(
            thread_id,
            MemberId(body.assignee_id),
            auth.member_id(),
            body.note,
        )
        .await?;
    super::publish_stored(&state, stored).await;
    Ok(Json(thread))
}

pub async fn unassign_thread(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiPath(id): ApiPath<uuid::Uuid>,
    ApiOptionalJson(_body): ApiOptionalJson<UnassignThread>,
) -> ApiResult<Json<Thread>> {
    cap(&auth, THREAD_TRANSITION)?;
    let thread_id = ThreadId(id);
    // `ensure_thread_access` already resolves + workspace-checks the thread;
    // the prior `resolve_thread_context` + `ensure_workspace` was a redundant
    // second fetch (this handler doesn't use the resolved context).
    maidan_auth::ensure_thread_access(state.store.as_ref(), &auth, thread_id).await?;
    let (thread, stored) = state
        .store
        .unassign_thread_with_event(thread_id, auth.member_id())
        .await?;
    super::publish_stored(&state, stored).await;
    Ok(Json(thread))
}

/// Set a thread's durable owner — the accountable party, Rename a thread —
/// titled threads become editable so a post-derived thread can be given a real
/// name. `thread:transition` + thread access. Rejects a blank title (a rename
/// must name the thread).
pub async fn rename_thread(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiPath(id): ApiPath<uuid::Uuid>,
    ApiJson(body): ApiJson<RenameThread>,
) -> ApiResult<Json<Thread>> {
    cap(&auth, THREAD_TRANSITION)?;
    let title = body.title.trim();
    if title.is_empty() {
        return Err(ApiError::BadRequest("title must not be empty".into()));
    }
    let thread_id = ThreadId(id);
    maidan_auth::ensure_thread_access(state.store.as_ref(), &auth, thread_id).await?;
    let thread = state
        .store
        .set_thread_title(thread_id, Some(title.to_string()))
        .await?;
    Ok(Json(thread))
}

/// distinct from the assignee/claimer. Governance, so `thread:transition` +
/// thread access. Once set, the owner opts the thread into separation of duties:
/// the claimer can no longer land its own work (enforced in the FSM transition).
/// `owner_id` is a target, not the caller, so there is no acting-member guard.
pub async fn set_thread_owner(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiPath(id): ApiPath<uuid::Uuid>,
    ApiJson(body): ApiJson<SetThreadOwner>,
) -> ApiResult<Json<Thread>> {
    cap(&auth, THREAD_TRANSITION)?;
    let thread_id = ThreadId(id);
    maidan_auth::ensure_thread_access(state.store.as_ref(), &auth, thread_id).await?;
    let thread = state
        .store
        .set_thread_owner(thread_id, Some(MemberId(body.owner_id)))
        .await?;
    Ok(Json(thread))
}

/// Clear a thread's owner — lifts separation of duties.
pub async fn remove_thread_owner(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiPath(id): ApiPath<uuid::Uuid>,
) -> ApiResult<Json<Thread>> {
    cap(&auth, THREAD_TRANSITION)?;
    let thread_id = ThreadId(id);
    maidan_auth::ensure_thread_access(state.store.as_ref(), &auth, thread_id).await?;
    let thread = state.store.set_thread_owner(thread_id, None).await?;
    Ok(Json(thread))
}

pub async fn claim_thread(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiPath(id): ApiPath<uuid::Uuid>,
    ApiOptionalJson(_body): ApiOptionalJson<ClaimThread>,
) -> ApiResult<Json<ThreadClaimResult>> {
    cap(&auth, THREAD_TRANSITION)?;
    let thread_id = ThreadId(id);
    // `ensure_thread_access` already resolves + workspace-checks the thread;
    // the prior `resolve_thread_context` + `ensure_workspace` was a redundant
    // second fetch (this handler doesn't use the resolved context).
    maidan_auth::ensure_thread_access(state.store.as_ref(), &auth, thread_id).await?;
    let member_id = auth.member_id();
    // An ended thread is refused for that before the park a cancel leaves
    // on it: un-parking would not make it claimable. The store reads the
    // state again in the claim's transaction, so a close that lands after
    // this read is refused the same way.
    let thread = state.store.get_thread(thread_id).await?;
    maidan_store::thread_liveness::refuse_ended(&thread, "a claim")?;
    // Unclaimable: a parked thread refuses an explicit claim, just as
    // `claim_next` skips it. Un-park it (DELETE …/unclaimable) to work it.
    if let Some(u) = state.store.get_thread_unclaimable(thread_id).await? {
        // A cancel parks and closes in one commit, which can land between
        // the state read above and this one: read the state again so the
        // caller is told the thread ended, not only that it is parked.
        maidan_store::thread_liveness::refuse_ended(
            &state.store.get_thread(thread_id).await?,
            "a claim",
        )?;
        return Err(ApiError::Conflict(format!(
            "thread is parked (unclaimable): {}",
            u.reason
        )));
    }
    // Explicit block: same 409 as the 363 park — `claim_next` already skips the
    // row; an explicit claim must not sneak past.
    if let Some(b) = state.store.get_thread_block(thread_id).await? {
        return Err(ApiError::Conflict(format!(
            "thread is blocked ({})",
            b.reason.as_str()
        )));
    }
    // WIP limit: refuse an explicit claim that would push the member past their
    // workspace cap — 409, distinct from `claim_next`'s silent null. Skipped
    // when the member already holds this thread (a re-claim is not a new slot),
    // so a heartbeat-style re-claim never 409s.
    if thread.assignee_id != Some(member_id) {
        let channel = state.store.get_channel(thread.channel_id).await?;
        if super::at_wip_limit(state.store.as_ref(), channel.workspace_id, member_id).await? {
            return Err(ApiError::Conflict(format!(
                "member {} is at the workspace WIP limit; release or finish a claim first",
                member_id.0
            )));
        }
    }
    let (mut result, stored) = state
        .store
        .claim_thread_with_event(thread_id, member_id)
        .await?;
    if let Some(stored) = stored {
        super::publish_stored(&state, stored).await;
    }
    maidan_mcp::claim_lease::attach_handover(state.store.as_ref(), &mut result.thread).await;
    Ok(Json(result))
}

/// `PUT /threads/:id/unclaimable` — park a thread from dispatch with a reason:
/// `claim_next` skips it and an explicit `claim` is refused, until cleared.
/// `thread:transition` + thread access. Upserts (a re-mark updates the
/// reason/actor).
pub async fn mark_thread_unclaimable(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiPath(id): ApiPath<uuid::Uuid>,
    ApiJson(body): ApiJson<MarkUnclaimable>,
) -> ApiResult<Json<ThreadUnclaimable>> {
    let thread_id = ThreadId(id);
    cap(&auth, THREAD_TRANSITION)?;
    maidan_auth::ensure_thread_access(state.store.as_ref(), &auth, thread_id).await?;
    let reason = body.reason.trim();
    if reason.is_empty() {
        return Err(ApiError::BadRequest("reason must not be empty".into()));
    }
    Ok(Json(
        state
            .store
            .mark_thread_unclaimable(thread_id, reason, auth.member_id())
            .await?,
    ))
}

/// `POST /threads/:id/cancel` — close a task without its work being done, park
/// it from dispatch and end any live claim; see
/// [`maidan_store::Store::cancel_thread`]. Needs `workspace:write`; with it a
/// caller may cancel a thread it created, and with `thread:transition` as well
/// any thread it can reach. A repeat answers `200` with the first cancel and
/// `replayed: true`; a thread that closed some other way is `409`.
pub async fn cancel_thread(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiPath(id): ApiPath<uuid::Uuid>,
    ApiJson(body): ApiJson<CancelThread>,
) -> ApiResult<Json<CancelledThread>> {
    // One gate on both surfaces: MCP admits a tool on a single capability,
    // so `workspace:write` admits the call here too, and `thread:transition`
    // only widens it from the caller's own threads to any it can reach.
    cap(&auth, WORKSPACE_WRITE)?;
    let authority = if auth.has_capability(THREAD_TRANSITION) {
        CancelAuthority::Transition
    } else {
        CancelAuthority::Creator
    };
    let thread_id = ThreadId(id);
    let reason = validated_cancel_reason(&body.reason).map_err(ApiError::BadRequest)?;
    maidan_auth::ensure_thread_access(state.store.as_ref(), &auth, thread_id).await?;
    match state
        .store
        .cancel_thread(thread_id, auth.member_id(), reason, authority)
        .await?
    {
        CancelOutcome::Cancelled { cancelled, events } => {
            for stored in events {
                publish_stored(&state, stored).await;
            }
            let uris = maidan_mcp::resource_updates::uris_for_thread_transition(
                state.store.as_ref(),
                thread_id,
            )
            .await;
            state.mcp.publish_resource_uris(uris).await;
            Ok(Json(cancelled))
        }
        CancelOutcome::AlreadyCancelled(cancelled) => Ok(Json(cancelled)),
        CancelOutcome::NotCreator => Err(ApiError::Forbidden(NOT_CREATOR.into())),
        CancelOutcome::AlreadyFinished(finished) => Err(ApiError::Conflict(format!(
            "thread is already {}; there is nothing to cancel",
            finished.as_str()
        ))),
    }
}

/// Why a caller without `thread:transition` was refused a cancel.
const NOT_CREATOR: &str = "only the member that created this thread may cancel it \
                           without thread:transition";

/// `PUT /threads/:id/block` — set (upsert) an explicit dispatch block.
/// `claim_next` skips the thread and an explicit `claim` is 409 until cleared.
/// `thread:transition` + thread access.
pub async fn set_thread_block(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiPath(id): ApiPath<uuid::Uuid>,
    ApiJson(body): ApiJson<SetThreadBlock>,
) -> ApiResult<Json<ThreadBlock>> {
    let thread_id = ThreadId(id);
    cap(&auth, THREAD_TRANSITION)?;
    maidan_auth::ensure_thread_access(state.store.as_ref(), &auth, thread_id).await?;
    let (block, _event) = state
        .store
        .set_thread_block(thread_id, body.reason, auth.member_id(), body.note)
        .await?;
    Ok(Json(block))
}

/// `GET /threads/:id/block` — the thread's explicit block, or `404` when
/// unblocked. `workspace:read` + thread access.
pub async fn get_thread_block(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiPath(id): ApiPath<uuid::Uuid>,
) -> ApiResult<Json<ThreadBlock>> {
    let thread_id = ThreadId(id);
    cap(&auth, WORKSPACE_READ)?;
    maidan_auth::ensure_thread_access(state.store.as_ref(), &auth, thread_id).await?;
    match state.store.get_thread_block(thread_id).await? {
        Some(block) => Ok(Json(block)),
        None => Err(ApiError::NotFound),
    }
}

/// `PUT /threads/:id/status` — declare the agent's self-reported status.
/// `working`, `needs_input`, `needs_review`, `blocked`, or `done` with a
/// one-sentence note. By the claim holder or owner; `stalled` is refused
/// (system-computed only). Supersedes any prior declaration. `needs_input` may
/// carry a `question` with options, and any other status the `answer_received`
/// that confirms one. `thread:transition` + thread access.
pub async fn declare_thread_status(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiPath(id): ApiPath<uuid::Uuid>,
    ApiJson(body): ApiJson<DeclareStatusRequest>,
) -> ApiResult<Json<DeclaredThreadStatus>> {
    let thread_id = ThreadId(id);
    cap(&auth, THREAD_TRANSITION)?;
    maidan_auth::ensure_thread_access(state.store.as_ref(), &auth, thread_id).await?;
    let note = maidan_types::status_note(&body.note).map_err(ApiError::BadRequest)?;
    let step = maidan_types::QuestionStep::read(body.status, body.question, body.answer_received)
        .map_err(ApiError::BadRequest)?;
    let (declared, stored) = state
        .store
        .declare_thread_status_with(thread_id, body.status, note, auth.member_id(), step)
        .await?;
    publish_stored(&state, stored).await;
    Ok(Json(declared))
}

/// `POST /threads/:id/question/answer`: a person answers the question an agent
/// asked on the thread, with one of its options, in their own words, or both.
/// The answer is posted as their message, and the agent's wait ends. Only a
/// person acting for themselves answers: an agent holding their delegation
/// does not, and neither does whoever asked. A question that was taken back,
/// replaced or already answered is a `409`. `message:post` + thread access.
pub async fn answer_thread_question(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiPath(id): ApiPath<uuid::Uuid>,
    ApiJson(body): ApiJson<AnswerQuestionRequest>,
) -> ApiResult<Json<ThreadQuestion>> {
    let thread_id = ThreadId(id);
    cap(&auth, MESSAGE_POST)?;
    let ctx = maidan_auth::authorize_thread(state.store.as_ref(), &auth, thread_id).await?;
    let member = state
        .store
        .get_member_in(ctx.workspace_id, auth.member_id())
        .await?;
    if member.kind != MemberKind::Human || auth.actor_id() != auth.member_id() {
        return Err(ApiError::Forbidden(
            "only a person, acting for themselves, answers a question".into(),
        ));
    }
    let answer = maidan_types::NewQuestionAnswer {
        option: body.option,
        text: body.text,
    };
    post_question_answer(
        &state,
        ctx.workspace_id,
        thread_id,
        body.question_id,
        answer,
        member.id,
        None,
    )
    .await
    .map(Json)
}

/// Record a person's answer and tell the task. The caller has checked that
/// `answered_by` is that person and may read the thread; `via` names the
/// bridge they answered through.
pub(crate) async fn post_question_answer(
    state: &AppState,
    workspace_id: WorkspaceId,
    thread_id: ThreadId,
    question_id: maidan_types::QuestionId,
    answer: maidan_types::NewQuestionAnswer,
    answered_by: MemberId,
    via: Option<maidan_types::MessageProvenance>,
) -> ApiResult<ThreadQuestion> {
    let dm_conversation_id = state
        .store
        .dm_conversation_for_thread(thread_id)
        .await?
        .map(|d| d.id);
    let (question, message, stored) = state
        .store
        .answer_thread_question(
            thread_id,
            question_id,
            answer,
            answered_by,
            dm_conversation_id,
            via,
        )
        .await?;
    publish_stored(state, stored).await;
    super::publish_routed_mentions(state, thread_id, workspace_id, &message).await;
    Ok(question)
}

/// `GET /threads/:id/status` — the thread's active status declaration, or
/// `404` when cleared. `workspace:read` + thread access.
pub async fn get_thread_status(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiPath(id): ApiPath<uuid::Uuid>,
) -> ApiResult<Json<ThreadStatusDeclaration>> {
    let thread_id = ThreadId(id);
    cap(&auth, WORKSPACE_READ)?;
    maidan_auth::ensure_thread_access(state.store.as_ref(), &auth, thread_id).await?;
    match state.store.get_thread_status(thread_id).await? {
        Some(status) => Ok(Json(status)),
        None => Err(ApiError::NotFound),
    }
}

/// `GET /threads/:id/version`: how many writes the thread's content has seen
/// (messages, result, title and description, linked artifacts). A decision
/// names the version it was shown. `workspace:read` + thread access.
pub async fn get_thread_version(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiPath(id): ApiPath<uuid::Uuid>,
) -> ApiResult<Json<ThreadVersion>> {
    let thread_id = ThreadId(id);
    cap(&auth, WORKSPACE_READ)?;
    maidan_auth::ensure_thread_access(state.store.as_ref(), &auth, thread_id).await?;
    let version = state.store.thread_version(thread_id).await?;
    Ok(Json(ThreadVersion { thread_id, version }))
}

/// `GET /threads/:id/artifacts`: the artifacts linked to the thread as
/// evidence, in the order they were linked. `workspace:read` + thread access.
pub async fn list_thread_artifacts(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiPath(id): ApiPath<uuid::Uuid>,
) -> ApiResult<Json<Vec<ThreadArtifact>>> {
    let thread_id = ThreadId(id);
    cap(&auth, WORKSPACE_READ)?;
    maidan_auth::ensure_thread_access(state.store.as_ref(), &auth, thread_id).await?;
    Ok(Json(state.store.list_thread_artifacts(thread_id).await?))
}

/// `GET /threads/:id/digest`: the thread's current digest (C10, summarize
/// once), the newest linked artifact of kind `digest`, with its sha256 so a
/// reader fetches the bytes once and caches them by hash. `404` when none is
/// linked. `workspace:read` + thread access.
pub async fn get_thread_digest(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiPath(id): ApiPath<uuid::Uuid>,
) -> ApiResult<Json<ThreadDigest>> {
    let thread_id = ThreadId(id);
    cap(&auth, WORKSPACE_READ)?;
    maidan_auth::ensure_thread_access(state.store.as_ref(), &auth, thread_id).await?;
    maidan_store::thread_digest::current(state.store.as_ref(), auth.workspace_id(), thread_id)
        .await?
        .map(Json)
        .ok_or(ApiError::NotFound)
}

/// `GET /threads/:id/review-packet`: what the thread's current review was
/// handed (its version, result hash and linked artifacts) and the root of that
/// manifest, recorded at `start_review`. `404` before any review.
/// `workspace:read` + thread access.
pub async fn get_review_packet(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiPath(id): ApiPath<uuid::Uuid>,
) -> ApiResult<Json<ReviewPacket>> {
    let thread_id = ThreadId(id);
    cap(&auth, WORKSPACE_READ)?;
    maidan_auth::ensure_thread_access(state.store.as_ref(), &auth, thread_id).await?;
    state
        .store
        .latest_review_packet(thread_id)
        .await?
        .map(Json)
        .ok_or(ApiError::NotFound)
}

/// `GET /threads/:id/evidence`: the thread's evidence timeline, oldest
/// first: linked artifacts, evidence records, the standing result, land-gate verdicts, every
/// review hand-off with its packet, and every review verdict, with whether
/// the evidence moved since the latest hand-off. A read of what was
/// recorded; it decides nothing. `workspace:read` + thread access.
pub async fn get_evidence_timeline(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiPath(id): ApiPath<uuid::Uuid>,
) -> ApiResult<Json<maidan_types::EvidenceTimeline>> {
    let thread_id = ThreadId(id);
    cap(&auth, WORKSPACE_READ)?;
    maidan_auth::ensure_thread_access(state.store.as_ref(), &auth, thread_id).await?;
    let store = state.store.as_ref();
    let thread_version = store.thread_version(thread_id).await?;
    let sources = maidan_types::EvidenceSources {
        artifacts: store.list_thread_artifacts(thread_id).await?,
        records: store.list_evidence_records(thread_id).await?,
        result: store.get_thread_result(thread_id).await?,
        land_gate: store.list_land_gate_history(thread_id).await?,
        packets: store.list_review_packets(thread_id).await?,
        verdicts: store.list_review_history(thread_id).await?,
    };
    Ok(Json(maidan_types::EvidenceTimeline::assemble(
        thread_id,
        thread_version,
        sources,
    )))
}

/// `POST /threads/:id/evidence-records`: attach an evidence record (a test
/// run, a CI run, a diff, an outside review verdict, a screenshot by URL, or
/// a note) to the thread. `201` with the record; emits `evidence_added`.
/// `400` for a record that points at nothing or a malformed URL or digest.
/// `workspace:write` + thread access.
pub async fn add_evidence_record(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiPath(id): ApiPath<uuid::Uuid>,
    ApiJson(body): ApiJson<maidan_types::NewEvidenceRecord>,
) -> ApiResult<(StatusCode, Json<maidan_types::EvidenceRecord>)> {
    let thread_id = ThreadId(id);
    cap(&auth, WORKSPACE_WRITE)?;
    maidan_auth::ensure_thread_access(state.store.as_ref(), &auth, thread_id).await?;
    let record = body.normalized().map_err(ApiError::BadRequest)?;
    let (record, stored) = state
        .store
        .add_evidence_record_with_event(thread_id, &record, auth.member_id())
        .await?;
    publish_stored(&state, stored).await;
    Ok((StatusCode::CREATED, Json(record)))
}

/// `GET /threads/:id/evidence-records`: the thread's evidence records,
/// oldest first. `workspace:read` + thread access.
pub async fn list_evidence_records(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiPath(id): ApiPath<uuid::Uuid>,
) -> ApiResult<Json<Vec<maidan_types::EvidenceRecord>>> {
    let thread_id = ThreadId(id);
    cap(&auth, WORKSPACE_READ)?;
    maidan_auth::ensure_thread_access(state.store.as_ref(), &auth, thread_id).await?;
    Ok(Json(state.store.list_evidence_records(thread_id).await?))
}

/// A sha256 path segment in its one stored form, lowercase hex. A malformed
/// one is a 400, not an artifact that does not exist.
fn canonical_sha256(hex: &str) -> Result<String, ApiError> {
    maidan_artifacts::Sha256::from_hex(hex)
        .map(|sha| sha.to_hex())
        .map_err(|e| ApiError::BadRequest(e.to_string()))
}

/// `PUT /threads/:id/artifacts/:sha256`: link an artifact the thread's
/// workspace holds to the thread. `404` when the workspace holds no artifact
/// with that hash. `200` with the link, new or already there.
/// `workspace:write` + thread access.
pub async fn link_thread_artifact(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiPath((id, sha256)): ApiPath<(uuid::Uuid, String)>,
) -> ApiResult<Json<ThreadArtifact>> {
    let thread_id = ThreadId(id);
    cap(&auth, WORKSPACE_WRITE)?;
    let sha256 = canonical_sha256(&sha256)?;
    maidan_auth::ensure_thread_access(state.store.as_ref(), &auth, thread_id).await?;
    let (link, _new) = state
        .store
        .link_thread_artifact(thread_id, &sha256, auth.member_id())
        .await?;
    Ok(Json(link))
}

/// `DELETE /threads/:id/artifacts/:sha256`: unlink an artifact from the
/// thread. `204` when it was linked, `404` when it was not.
/// `workspace:write` + thread access.
pub async fn unlink_thread_artifact(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiPath((id, sha256)): ApiPath<(uuid::Uuid, String)>,
) -> ApiResult<StatusCode> {
    let thread_id = ThreadId(id);
    cap(&auth, WORKSPACE_WRITE)?;
    let sha256 = canonical_sha256(&sha256)?;
    maidan_auth::ensure_thread_access(state.store.as_ref(), &auth, thread_id).await?;
    if state
        .store
        .unlink_thread_artifact(thread_id, &sha256)
        .await?
    {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError::NotFound)
    }
}

/// `DELETE /threads/:id/block` — clear the explicit block and emit
/// `BlockedResolved` (bus-notify via `publish_stored`). `204` when it was
/// blocked, `404` when it was not. `thread:transition` + thread access.
pub async fn clear_thread_block(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiPath(id): ApiPath<uuid::Uuid>,
) -> ApiResult<StatusCode> {
    let thread_id = ThreadId(id);
    cap(&auth, THREAD_TRANSITION)?;
    maidan_auth::ensure_thread_access(state.store.as_ref(), &auth, thread_id).await?;
    let (cleared, stored) = state
        .store
        .clear_thread_block_with_event(thread_id, auth.member_id())
        .await?;
    if let Some(stored) = stored {
        super::publish_stored(&state, stored).await;
    }
    if cleared.is_some() {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError::NotFound)
    }
}

/// `DELETE /threads/:id/unclaimable` — un-park a thread (it becomes claimable
/// again). `204` when it was parked, `404` when it was not. `thread:transition`
/// + thread access.
pub async fn mark_thread_claimable(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiPath(id): ApiPath<uuid::Uuid>,
) -> ApiResult<StatusCode> {
    let thread_id = ThreadId(id);
    cap(&auth, THREAD_TRANSITION)?;
    maidan_auth::ensure_thread_access(state.store.as_ref(), &auth, thread_id).await?;
    if state.store.mark_thread_claimable(thread_id).await? {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError::NotFound)
    }
}

/// `PUT /threads/:id/wait` — set (upsert) a wait timer on a thread: it is
/// waiting until `wait_until`, and on timeout the sweeper escalates via
/// `on_timeout` (default `notify`) — never a decision. `thread:transition` +
/// thread access.
pub async fn set_thread_wait(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiPath(id): ApiPath<uuid::Uuid>,
    ApiJson(body): ApiJson<SetThreadWait>,
) -> ApiResult<Json<ThreadWait>> {
    let thread_id = ThreadId(id);
    cap(&auth, THREAD_TRANSITION)?;
    maidan_auth::ensure_thread_access(state.store.as_ref(), &auth, thread_id).await?;
    let reason = body
        .reason
        .as_deref()
        .map(str::trim)
        .filter(|r| !r.is_empty());
    Ok(Json(
        state
            .store
            .set_thread_wait(
                thread_id,
                body.wait_until,
                body.on_timeout.unwrap_or_default(),
                reason,
                auth.member_id(),
            )
            .await?,
    ))
}

/// `DELETE /threads/:id/wait` — cancel a thread's wait (the awaited thing
/// happened). `204` when a wait existed, `404` when not. `thread:transition`.
pub async fn cancel_thread_wait(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiPath(id): ApiPath<uuid::Uuid>,
) -> ApiResult<StatusCode> {
    let thread_id = ThreadId(id);
    cap(&auth, THREAD_TRANSITION)?;
    maidan_auth::ensure_thread_access(state.store.as_ref(), &auth, thread_id).await?;
    if state.store.cancel_thread_wait(thread_id).await? {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError::NotFound)
    }
}

/// `GET /threads/:id/wait` — the thread's wait, or `404`. `workspace:read` +
/// thread access.
pub async fn get_thread_wait(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiPath(id): ApiPath<uuid::Uuid>,
) -> ApiResult<Json<ThreadWait>> {
    let thread_id = ThreadId(id);
    cap(&auth, WORKSPACE_READ)?;
    maidan_auth::ensure_thread_access(state.store.as_ref(), &auth, thread_id).await?;
    match state.store.get_thread_wait(thread_id).await? {
        Some(wait) => Ok(Json(wait)),
        None => Err(ApiError::NotFound),
    }
}

/// `PUT /threads/:id/priority` — set (upsert) a thread's dispatch priority.
/// `claim_next` orders by an effective rank = this priority aged up the longer
/// a thread waits, so priority jumps the queue without starving long-waiting
/// tasks. `thread:transition` + thread access.
pub async fn set_thread_priority(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiPath(id): ApiPath<uuid::Uuid>,
    ApiJson(body): ApiJson<SetThreadPriority>,
) -> ApiResult<Json<ThreadPriority>> {
    let thread_id = ThreadId(id);
    cap(&auth, THREAD_TRANSITION)?;
    maidan_auth::ensure_thread_access(state.store.as_ref(), &auth, thread_id).await?;
    Ok(Json(
        state
            .store
            .set_thread_priority(thread_id, body.priority, auth.member_id())
            .await?,
    ))
}

/// `GET /threads/:id/priority` — the thread's dispatch-priority record, or
/// `404` (absence = the default priority 0). `workspace:read` + thread access.
pub async fn get_thread_priority(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiPath(id): ApiPath<uuid::Uuid>,
) -> ApiResult<Json<ThreadPriority>> {
    let thread_id = ThreadId(id);
    cap(&auth, WORKSPACE_READ)?;
    maidan_auth::ensure_thread_access(state.store.as_ref(), &auth, thread_id).await?;
    match state.store.get_thread_priority(thread_id).await? {
        Some(priority) => Ok(Json(priority)),
        None => Err(ApiError::NotFound),
    }
}

/// A member's work queue: threads assigned to them. Filtered to threads the
/// *caller* can access (RBAC-consistent with search / context).
pub async fn list_assigned_threads(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiPath(id): ApiPath<uuid::Uuid>,
) -> ApiResult<Json<Vec<Thread>>> {
    cap(&auth, WORKSPACE_READ)?;
    let member_id = MemberId(id);
    let member = requested_member(&state, &auth, member_id).await?;
    let threads = state
        .store
        .list_assigned_threads(member.workspace_id, member_id)
        .await?;
    let mut visible = Vec::with_capacity(threads.len());
    for t in threads {
        if maidan_auth::can_access_thread(state.store.as_ref(), &auth, t.id).await? {
            visible.push(t);
        }
    }
    Ok(Json(visible))
}

/// `GET /members/:id/wip` — a member's live-claim count against their
/// workspace's WIP limit, for occupancy/backpressure decisions.
/// `workspace:read`, same-workspace.
pub async fn get_member_wip(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiPath(id): ApiPath<uuid::Uuid>,
) -> ApiResult<Json<MemberWipView>> {
    cap(&auth, WORKSPACE_READ)?;
    let member_id = MemberId(id);
    let member = requested_member(&state, &auth, member_id).await?;
    Ok(Json(MemberWipView {
        live_claims: state.store.count_live_claims(member_id).await?,
        limit: state.store.get_wip_limit(member.workspace_id).await?,
    }))
}

/// Atomically claim the oldest unassigned thread in a channel — the "pull the
/// next task" primitive. Returns the claimed thread, or `null` when the channel
/// has no unassigned work. A successful claim includes a content-addressed
/// `pin` `{uri, content_hash}` (the assignment event).
pub async fn claim_next_thread(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiPath(cid): ApiPath<uuid::Uuid>,
    ApiOptionalJson(body): ApiOptionalJson<ClaimNextThread>,
) -> ApiResult<Json<Option<ClaimedThread>>> {
    cap(&auth, THREAD_TRANSITION)?;
    let lease_secs = state.mcp.claim_lease_policy().lease_for(body.lease_secs)?;
    let repo = body
        .repo
        .as_deref()
        .map(maidan_types::normalize_repo)
        .transpose()
        .map_err(ApiError::BadRequest)?;
    let channel = state.store.get_channel(ChannelId(cid)).await?;
    ensure_workspace(&auth, channel.workspace_id)?;
    maidan_auth::ensure_channel_access(state.store.as_ref(), &auth, channel.id).await?;
    let member_id = auth.member_id();
    // WIP limit: a member already at their workspace cap is handed no further
    // work — `claim_next` returns null (nothing dispatched), the same shape as
    // an empty queue. `wait_for_ready` / the occupancy view show whether there
    // is work waiting vs. the caller being capped.
    if super::at_wip_limit(state.store.as_ref(), channel.workspace_id, member_id).await? {
        return Ok(Json(None));
    }
    let claimed = state
        .store
        .claim_next_thread_with_event(
            channel.id,
            member_id,
            Some(lease_secs),
            repo.as_deref(),
            body.engine,
            body.lane,
            body.kind,
        )
        .await?;
    publish_claim(&state, claimed).await.map(Json)
}

/// `POST /workspaces/:wid/threads/claim-next` — the channel route's claim
/// across every channel of the workspace the caller may read, so an agent
/// serving a whole workspace makes one call instead of one per channel. The
/// store applies the read rule (a private channel's threads to its members, a
/// DM's to its participants); the channel route's filters, order, lease and
/// WIP limit all hold. `null` when nothing is claimable.
pub async fn claim_next_workspace_thread(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiPath(wid): ApiPath<uuid::Uuid>,
    ApiOptionalJson(body): ApiOptionalJson<ClaimNextThread>,
) -> ApiResult<Json<Option<ClaimedThread>>> {
    cap(&auth, THREAD_TRANSITION)?;
    let lease_secs = state.mcp.claim_lease_policy().lease_for(body.lease_secs)?;
    let repo = body
        .repo
        .as_deref()
        .map(maidan_types::normalize_repo)
        .transpose()
        .map_err(ApiError::BadRequest)?;
    let workspace_id = WorkspaceId(wid);
    ensure_workspace(&auth, workspace_id)?;
    if super::at_wip_limit(state.store.as_ref(), workspace_id, auth.member_id()).await? {
        return Ok(Json(None));
    }
    let claimed = state
        .store
        .claim_next_workspace_thread_with_event(
            workspace_id,
            auth.member_id(),
            Some(lease_secs),
            repo.as_deref(),
            body.engine,
            body.lane,
            body.kind,
        )
        .await?;
    publish_claim(&state, claimed).await.map(Json)
}

/// Publish a `claim_next`'s events and shape its answer. A reclaim may emit two
/// events: ClaimExpired (dead holder) then the claim's ThreadAssignmentChanged.
/// Publish in order.
async fn publish_claim(
    state: &AppState,
    (claimed, events): (Option<Thread>, Vec<StoredEvent>),
) -> ApiResult<Option<ClaimedThread>> {
    for stored in &events {
        super::publish_stored(state, stored.clone()).await;
    }
    let Some(thread) = claimed else {
        return Ok(None);
    };
    let thread_id = thread.id;
    let mut claimed =
        claimed_thread(thread, &events).map_err(|e| ApiError::Internal(e.to_string()))?;
    // Added after the pin, so the pin stays the hash of the row the store
    // returned. Best effort, as on MCP: the claim has happened, and a failed
    // read must not cost the claimant its answer and so its lease.
    claimed.thread.attributes = match state.store.get_thread_attributes(thread_id).await {
        Ok(attributes) => Some(attributes),
        Err(err) => {
            tracing::warn!(thread_id = %thread_id.0, error = %err, "claim: attributes not read");
            None
        }
    };
    maidan_mcp::claim_lease::attach_handover(state.store.as_ref(), &mut claimed.thread).await;
    Ok(Some(claimed))
}

/// Extend a claimed thread's lease (heartbeat), for the current assignee only.
/// `409 claim-lost` if the caller does not hold the thread under a live lease,
/// including one that expired before anything reaped it.
pub async fn renew_claim(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiPath(id): ApiPath<uuid::Uuid>,
    ApiJson(body): ApiJson<RenewClaim>,
) -> ApiResult<Json<Thread>> {
    cap(&auth, THREAD_TRANSITION)?;
    let lease_secs = maidan_mcp::claim_lease::check_lease_secs(body.lease_secs)?;
    let thread_id = ThreadId(id);
    // `ensure_thread_access` already resolves + workspace-checks the thread;
    // the prior `resolve_thread_context` + `ensure_workspace` was a redundant
    // second fetch (this handler doesn't use the resolved context).
    maidan_auth::ensure_thread_access(state.store.as_ref(), &auth, thread_id).await?;
    let thread = state
        .store
        .renew_claim(
            thread_id,
            auth.member_id(),
            ClaimLeaseId(body.claim_lease_id),
            lease_secs,
        )
        .await?;
    Ok(Json(thread))
}

/// Acknowledge a claim and start the working clock, for the current holder
/// presenting the matching fencing token under a live lease. `409
/// claim-lost` if the caller isn't the holder, the token is stale or the
/// lease expired, as `renew_claim` answers; `404` only when the thread does
/// not exist. Idempotent: the first start time is kept.
pub async fn acknowledge_claim(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiPath(id): ApiPath<uuid::Uuid>,
    ApiJson(body): ApiJson<AcknowledgeClaim>,
) -> ApiResult<Json<Thread>> {
    cap(&auth, THREAD_TRANSITION)?;
    let thread_id = ThreadId(id);
    maidan_auth::ensure_thread_access(state.store.as_ref(), &auth, thread_id).await?;
    let thread = state
        .store
        .acknowledge_claim(
            thread_id,
            auth.member_id(),
            ClaimLeaseId(body.claim_lease_id),
        )
        .await?;
    maidan_observability::observe_stage(
        maidan_observability::ThreadStage::Acknowledge,
        thread_id,
        None,
        None,
    );
    Ok(Json(thread))
}

/// Leave a checkpoint: where the work stands, for whoever holds the task next.
/// The newest replaces the last, and it outlives the claim. `409 claim-lost`
/// if the caller isn't the holder, the token is stale or the lease expired, as
/// `renew_claim` answers.
pub async fn checkpoint_claim(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiPath(id): ApiPath<uuid::Uuid>,
    ApiJson(body): ApiJson<CheckpointClaim>,
) -> ApiResult<Json<maidan_types::ClaimCheckpoint>> {
    cap(&auth, THREAD_TRANSITION)?;
    let thread_id = ThreadId(id);
    maidan_auth::ensure_thread_access(state.store.as_ref(), &auth, thread_id).await?;
    let checkpoint = maidan_types::NewClaimCheckpoint {
        done: body.done,
        remaining: body.remaining,
        next_step: body.next_step,
        branch: body.branch,
        head_sha: body.head_sha,
    }
    .checked()
    .map_err(ApiError::BadRequest)?;
    Ok(Json(
        state
            .store
            .write_claim_checkpoint(
                thread_id,
                auth.member_id(),
                ClaimLeaseId(body.claim_lease_id),
                checkpoint,
            )
            .await?,
    ))
}

/// Release a claim (graceful handoff): the current holder returns the thread to
/// the queue immediately by presenting its fencing token, instead of waiting
/// for the lease to lapse. `409 claim-lost` if the caller isn't the holder,
/// the token is stale or the lease expired, as `renew_claim` answers; `404`
/// only when the thread does not exist. Emits `ThreadAssignmentChanged`. A
/// `decline` is part of the fenced release, as over MCP.
pub async fn release_claim(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiPath(id): ApiPath<uuid::Uuid>,
    ApiJson(body): ApiJson<ReleaseClaim>,
) -> ApiResult<Json<Thread>> {
    cap(&auth, THREAD_TRANSITION)?;
    let thread_id = ThreadId(id);
    maidan_auth::ensure_thread_access(state.store.as_ref(), &auth, thread_id).await?;
    let decline = ClaimDecline::requested(body.decline, body.until, chrono::Utc::now())
        .map_err(ApiError::BadRequest)?;
    let (thread, stored) = state
        .store
        .release_claim_with_event(
            thread_id,
            auth.member_id(),
            ClaimLeaseId(body.claim_lease_id),
            decline,
        )
        .await?;
    super::publish_stored(&state, stored).await;
    Ok(Json(thread))
}

/// Release every live claim the calling member holds in the workspace, for a
/// claimant that restarted and lost its fencing tokens; the REST twin of MCP
/// `release_own_claims`. The member is the token's, never a body field, so a
/// call cannot touch another member's claims, and the workspace must be the
/// token's. Each release is the one `release_claim` makes (a
/// `ThreadAssignmentChanged` carrying `note`), fenced by the lease the store
/// reads in the same transaction.
pub async fn release_own_claims(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiPath(id): ApiPath<uuid::Uuid>,
    ApiOptionalJson(body): ApiOptionalJson<ReleaseOwnClaims>,
) -> ApiResult<Json<ReleasedClaims>> {
    cap(&auth, THREAD_TRANSITION)?;
    let workspace_id = WorkspaceId(id);
    ensure_workspace(&auth, workspace_id)?;
    let note = release_note(body.note).map_err(ApiError::BadRequest)?;
    let released = state
        .store
        .release_member_claims_with_events(workspace_id, auth.member_id(), Some(note))
        .await?;
    let mut thread_ids = Vec::with_capacity(released.len());
    for (thread, stored) in released {
        thread_ids.push(thread.id);
        publish_stored(&state, stored).await;
    }
    Ok(Json(ReleasedClaims {
        released: thread_ids,
    }))
}

/// Add a task-dependency edge: the path thread depends on
/// `depends_on_thread_id`. Both threads must be in the same workspace and
/// visible to the caller. `thread:transition` — dependency wiring is a workflow
/// op.
pub async fn add_thread_dependency(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiPath(id): ApiPath<uuid::Uuid>,
    ApiJson(body): ApiJson<AddThreadDependency>,
) -> ApiResult<StatusCode> {
    cap(&auth, THREAD_TRANSITION)?;
    let thread_id = ThreadId(id);
    let depends_on = ThreadId(body.depends_on_thread_id);
    // Authorize + resolve each thread in a single fetch.
    let ctx = maidan_auth::authorize_thread(state.store.as_ref(), &auth, thread_id).await?;
    // The dependency must be in the same workspace and visible to the caller too.
    let dep_ctx = maidan_auth::authorize_thread(state.store.as_ref(), &auth, depends_on).await?;
    if dep_ctx.workspace_id != ctx.workspace_id {
        return Err(ApiError::BadRequest(
            "dependency thread is in a different workspace".into(),
        ));
    }
    state
        .store
        .add_thread_dependency(thread_id, depends_on)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// A task's dependencies + whether it is ready (all deps terminal).
pub async fn list_thread_dependencies(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiPath(id): ApiPath<uuid::Uuid>,
) -> ApiResult<Json<ThreadDependenciesView>> {
    cap(&auth, WORKSPACE_READ)?;
    let thread_id = ThreadId(id);
    // `ensure_thread_access` already resolves + workspace-checks the thread;
    // the prior `resolve_thread_context` + `ensure_workspace` was a redundant
    // second fetch (this handler doesn't use the resolved context).
    maidan_auth::ensure_thread_access(state.store.as_ref(), &auth, thread_id).await?;
    let dependencies = state.store.list_thread_dependencies(thread_id).await?;
    let ready = state.store.thread_dependencies_satisfied(thread_id).await?;
    Ok(Json(ThreadDependenciesView {
        dependencies,
        ready,
    }))
}

/// Remove a dependency edge. `NotFound` if the edge doesn't exist.
pub async fn remove_thread_dependency(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiPath((id, dep_id)): ApiPath<(uuid::Uuid, uuid::Uuid)>,
) -> ApiResult<StatusCode> {
    cap(&auth, THREAD_TRANSITION)?;
    let thread_id = ThreadId(id);
    // `ensure_thread_access` already resolves + workspace-checks the thread;
    // the prior `resolve_thread_context` + `ensure_workspace` was a redundant
    // second fetch (this handler doesn't use the resolved context).
    maidan_auth::ensure_thread_access(state.store.as_ref(), &auth, thread_id).await?;
    if state
        .store
        .remove_thread_dependency(thread_id, ThreadId(dep_id))
        .await?
    {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError::NotFound)
    }
}

/// The tasks blocked by this thread — its dependents.
pub async fn list_thread_dependents(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiPath(id): ApiPath<uuid::Uuid>,
) -> ApiResult<Json<Vec<ThreadDependency>>> {
    cap(&auth, WORKSPACE_READ)?;
    let thread_id = ThreadId(id);
    // `ensure_thread_access` already resolves + workspace-checks the thread;
    // the prior `resolve_thread_context` + `ensure_workspace` was a redundant
    // second fetch (this handler doesn't use the resolved context).
    maidan_auth::ensure_thread_access(state.store.as_ref(), &auth, thread_id).await?;
    Ok(Json(state.store.list_thread_dependents(thread_id).await?))
}
