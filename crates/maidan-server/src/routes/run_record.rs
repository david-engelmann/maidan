//! Run records (Next 63): whether a workspace keeps them, keeping one for a
//! live claim, and a thread's claims with the transcript each left.

use axum::{
    extract::State,
    http::{HeaderMap, StatusCode},
    Extension, Json,
};
use maidan_artifacts::Sha256;
use maidan_auth::{
    capability::{THREAD_TRANSITION, TOKEN_ADMIN, WORKSPACE_READ},
    AuthContext,
};
use maidan_types::{
    check_transcript, ArtifactKind, AuditScope, ClaimLeaseId, NewArtifact, NewAuditEvent,
    RunRecord, ThreadId, ThreadRun, WorkspaceId, WorkspaceRunRecords,
};

use super::{cap, ensure_workspace, ApiResult};
use crate::dto::KeepRunRecord;
use crate::error::ApiError;
use crate::extract::{ApiJson, ApiPath};
use crate::state::AppState;

/// `GET /workspaces/:id/run-records` — whether a runner here should send what
/// its agent did. `workspace:read`.
pub async fn get_workspace_run_records(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiPath(id): ApiPath<uuid::Uuid>,
) -> ApiResult<Json<WorkspaceRunRecords>> {
    let workspace_id = WorkspaceId(id);
    cap(&auth, WORKSPACE_READ)?;
    ensure_workspace(&auth, workspace_id)?;
    Ok(Json(state.store.workspace_run_records(workspace_id).await?))
}

/// `PUT /workspaces/:id/run-records` — turn them on or off. It decides
/// whether everything an agent prints is kept, so it takes `token:admin` and
/// is audited.
pub async fn set_workspace_run_records(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiPath(id): ApiPath<uuid::Uuid>,
    ApiJson(body): ApiJson<WorkspaceRunRecords>,
) -> ApiResult<Json<WorkspaceRunRecords>> {
    let workspace_id = WorkspaceId(id);
    cap(&auth, TOKEN_ADMIN)?;
    ensure_workspace(&auth, workspace_id)?;
    let audit = NewAuditEvent {
        scope: AuditScope::Workspace(workspace_id),
        actor_id: Some(auth.actor_id()),
        action: "workspace.run_records.set".into(),
        target_kind: Some("workspace".into()),
        target_id: Some(workspace_id.0),
        metadata: serde_json::json!({ "enabled": body.enabled }),
    };
    state
        .store
        .set_workspace_run_records(workspace_id, body, audit)
        .await?;
    Ok(Json(body))
}

/// `POST /threads/:id/claim/run-record` — keep a transcript of a claim the
/// caller holds or held. Refused with nothing stored when the workspace has
/// run records off, the claim was never the caller's, or the transcript holds
/// the token it came with or a credential the egress guard knows.
pub async fn keep_run_record(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiPath(id): ApiPath<uuid::Uuid>,
    headers: HeaderMap,
    ApiJson(body): ApiJson<KeepRunRecord>,
) -> ApiResult<(StatusCode, Json<RunRecord>)> {
    cap(&auth, THREAD_TRANSITION)?;
    let thread_id = ThreadId(id);
    maidan_auth::ensure_thread_access(state.store.as_ref(), &auth, thread_id).await?;
    let token = crate::auth::bearer_from_headers(&headers);
    check_transcript(&body.transcript, token).map_err(ApiError::BadRequest)?;
    // The runner's job, checked here too: what is kept is read by people. The
    // lines are JSON, where a key that starts a line follows the `n` of a `\n`.
    let unescaped = body.transcript.replace("\\n", "\n");
    if let Some(kind) = crate::egress_guard::credential_kind(&unescaped) {
        return Err(ApiError::BadRequest(format!(
            "transcript holds {}; remove secrets before sending it",
            kind.describe()
        )));
    }
    // Read before the bytes are written, and again with the row.
    let workspace_id = auth.workspace_id();
    if !state
        .store
        .workspace_run_records(workspace_id)
        .await?
        .enabled
    {
        return Err(ApiError::Conflict(maidan_store::RUN_RECORDS_OFF.into()));
    }
    super::refuse_stored_bytes(&state, &auth)?;
    let bytes = bytes::Bytes::from(body.transcript);
    let sha: Sha256 = state.artifacts.put(bytes.clone()).await?;
    let kept = state
        .store
        .keep_run_record(
            thread_id,
            auth.member_id(),
            ClaimLeaseId(body.claim_lease_id),
            NewArtifact {
                sha256: sha.to_string(),
                size_bytes: bytes.len() as i64,
                mime_type: Some("text/plain; charset=utf-8".into()),
                filename: Some("run.txt".into()),
                kind: ArtifactKind::Transcript,
                uploaded_by: Some(auth.member_id()),
            },
        )
        .await;
    if kept.is_err() {
        super::reap_orphaned_blobs(
            state.store.as_ref(),
            &state.artifacts,
            workspace_id,
            &[sha.to_hex()],
        )
        .await;
    }
    let kept = kept?;
    maidan_artifacts::restore_if_reaped(state.artifacts.as_ref(), &sha, bytes).await?;
    Ok((StatusCode::CREATED, Json(kept)))
}

/// `GET /threads/:id/runs` — every claim of the thread, newest first: who held
/// it, from when to when, how it ended, and the transcript it left.
pub async fn list_thread_runs(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiPath(id): ApiPath<uuid::Uuid>,
) -> ApiResult<Json<Vec<ThreadRun>>> {
    cap(&auth, WORKSPACE_READ)?;
    let thread_id = ThreadId(id);
    maidan_auth::ensure_thread_access(state.store.as_ref(), &auth, thread_id).await?;
    Ok(Json(state.store.list_thread_runs(thread_id).await?))
}
