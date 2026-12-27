//! OpenAPI path stubs for routes whose spec entry lives here rather than in
//! `api.rs`.
//!
//! These are utoipa annotation carriers, not unwired routes: every one is
//! mounted in `app.rs` and covered by the `openapi_e2e` bijection against
//! `contracts/http-capability-map.json`. The banner used to read "missing from
//! `api.rs`", which scanned as "these routes are not implemented". The split is
//! purely where the annotation sits.

use crate::error::ProblemDetails;
use crate::openapi::responses::*;
use crate::reindex_ops::StartReindexEmbeddings;
use crate::review_account::{MintReviewAccount, MintedReviewAccount};
use maidan_types::ReindexJob;
use uuid::Uuid;

use crate::dto::*;
use crate::status::OperatorStatus;
use crate::thread_context::WorkspaceContext;
use maidan_types::*;

/// Purge a workspace's retained content
#[utoipa::path(
    post,
    path = "/workspaces/{id}/purge",
    tag = "workspaces",
    params(("id" = Uuid, Path, description = "Workspace id")),
    security(("bearerAuth" = [])),
    responses(
        (status = 200, description = "Messages purged"),
        (status = 403, response = Forbidden),
        (status = 404, response = NotFound),
        (status = 409, description = "The workspace is under legal hold", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub fn purge_workspace() {}

/// Export a workspace
#[utoipa::path(
    get,
    path = "/workspaces/{id}/export",
    tag = "workspaces",
    params(("id" = Uuid, Path, description = "Workspace id")),
    security(("bearerAuth" = [])),
    responses(
        (status = 200, description = "Signed workspace export envelope (maidan.workspace.export/1 JSON)"),
        (status = 400, response = BadRequest),
        (status = 403, response = Forbidden),
    )
)]
pub fn export_workspace() {}

/// Verify a signed workspace export
#[utoipa::path(
    post,
    path = "/workspaces/export/verify",
    tag = "workspaces",
    request_body(content = serde_json::Value, description = "A signed `maidan.workspace.export/1` envelope"),
    security(("bearerAuth" = [])),
    responses(
        (status = 200, body = VerifyExportResult, description = "Signature valid; tokens die on export"),
        (status = 400, description = "Tamper, bad signature, secret fields, or key not in pin", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, response = Forbidden),
    )
)]
pub fn verify_workspace_export() {}

/// Get the operator export public key
#[utoipa::path(
    get,
    path = "/operator/export-public-key",
    tag = "operator",
    security(("bearerAuth" = [])),
    responses(
        (status = 200, body = ExportPublicKey, description = "Operator Ed25519 public key for export verify pins"),
        (status = 400, response = BadRequest),
        (status = 403, response = Forbidden),
    )
)]
pub fn export_public_key() {}

/// Import a signed workspace export
#[utoipa::path(
    post,
    path = "/workspaces/import",
    tag = "workspaces",
    params(ImportQuery),
    request_body(content = serde_json::Value, description = "A signed `maidan.workspace.export/1` envelope"),
    security(("bearerAuth" = [])),
    responses(
        (status = 200, body = ImportResult, description = "Imported after signature verify; body is a signed maidan.workspace.export/1 envelope"),
        (status = 400, description = "Signature invalid or bundle rejected", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, response = Forbidden),
        (status = 404, response = NotFound),
        (status = 409, description = "restore mode: a workspace with the bundle's id already exists (retry with force=true)", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub fn import_workspace() {}

/// Get a workspace's usage counts
#[utoipa::path(
    get,
    path = "/workspaces/{id}/usage",
    tag = "workspaces",
    params(("id" = Uuid, Path, description = "Workspace id")),
    security(("bearerAuth" = [])),
    responses(
        (status = 200, body = WorkspaceUsage),
        (status = 403, response = Forbidden),
        (status = 404, response = NotFound),
    )
)]
pub fn get_workspace_usage() {}

/// Usage rollup for one workspace
#[utoipa::path(
    get,
    path = "/workspaces/{id}/usage-rollup",
    tag = "workspaces",
    params(("id" = Uuid, Path, description = "Workspace id")),
    security(("bearerAuth" = [])),
    responses(
        (status = 200, body = UsageRollup),
        (status = 403, response = Forbidden),
        (status = 404, response = NotFound),
    )
)]
pub fn get_workspace_usage_rollup() {}

/// Fleet conformance: a workspace's newest usage reports against a harness profile
#[utoipa::path(
    get,
    path = "/workspaces/{id}/usage-conformance",
    tag = "workspaces",
    params(("id" = Uuid, Path, description = "Workspace id"), FleetConformanceQuery),
    security(("bearerAuth" = [])),
    responses(
        (status = 200, body = FleetConformance),
        (status = 400, response = BadRequest),
        (status = 403, response = Forbidden),
        (status = 404, response = NotFound),
    )
)]
pub fn get_workspace_usage_conformance() {}

/// Model and effort by task class, learned from the usage ledger
#[utoipa::path(
    get,
    path = "/workspaces/{id}/usage-routing",
    tag = "workspaces",
    params(("id" = Uuid, Path, description = "Workspace id"), UsageRoutingQuery),
    security(("bearerAuth" = [])),
    responses(
        (status = 200, body = TaskClassRouting),
        (status = 400, response = BadRequest),
        (status = 403, response = Forbidden),
        (status = 404, response = NotFound),
    )
)]
pub fn get_workspace_usage_routing() {}

/// Per-seat cost, summed from the usage ledger by reporting member
#[utoipa::path(
    get,
    path = "/workspaces/{id}/usage-seats",
    tag = "workspaces",
    params(("id" = Uuid, Path, description = "Workspace id"), SeatCostParams),
    security(("bearerAuth" = [])),
    responses(
        (status = 200, body = SeatCosts),
        (status = 400, response = BadRequest),
        (status = 403, response = Forbidden),
        (status = 404, response = NotFound),
    )
)]
pub fn get_workspace_usage_seats() {}

/// What review sent back and cost, charged to the model and effort that wrote it
#[utoipa::path(
    get,
    path = "/workspaces/{id}/usage-rework",
    tag = "workspaces",
    params(("id" = Uuid, Path, description = "Workspace id"), ReworkParams),
    security(("bearerAuth" = [])),
    responses(
        (status = 200, body = Rework),
        (status = 400, response = BadRequest),
        (status = 403, response = Forbidden),
        (status = 404, response = NotFound),
    )
)]
pub fn get_workspace_usage_rework() {}

/// List a workspace's withdrawn messages
#[utoipa::path(
    get,
    path = "/workspaces/{id}/tombstones",
    tag = "workspaces",
    params(
        ("id" = Uuid, Path, description = "Workspace id"),
        ListTombstonesQuery,
    ),
    security(("bearerAuth" = [])),
    responses(
        (status = 200, body = [TombstoneRecord], description = "Tombstoned messages, newest first; include_purged reconstructs hard deletes"),
        (status = 403, response = Forbidden),
        (status = 404, response = NotFound),
    )
)]
pub fn list_workspace_tombstones() {}

/// Count a workspace's events by kind
#[utoipa::path(
    get,
    path = "/workspaces/{id}/kind-census",
    tag = "workspaces",
    params(
        ("id" = Uuid, Path, description = "Workspace id"),
        KindCensusQuery,
    ),
    security(("bearerAuth" = [])),
    responses(
        (status = 200, body = KindCensus, description = "EventKind counts for the workspace or a narrower scope"),
        (status = 403, response = Forbidden),
        (status = 404, response = NotFound),
    )
)]
pub fn get_workspace_kind_census() {}

/// List a workspace's thread results
#[utoipa::path(
    get,
    path = "/workspaces/{id}/results",
    tag = "workspaces",
    params(
        ("id" = Uuid, Path, description = "Workspace id"),
        ListThreadResultsQuery,
    ),
    security(("bearerAuth" = [])),
    responses(
        (status = 200, body = [ThreadResult], description = "Workspace thread results, newest first; optional exact result_kind facet"),
        (status = 403, response = Forbidden),
        (status = 404, response = NotFound),
    )
)]
pub fn list_workspace_results() {}

/// List a workspace's result deliveries
///
/// Every `(thread, target)` delivery row in the workspace, most recently
/// changed first: the per-thread `GET /threads/{id}/deliveries` gathered in
/// one read. Rows on threads the caller cannot access are omitted.
#[utoipa::path(
    get,
    path = "/workspaces/{wid}/result-deliveries",
    tag = "workspaces",
    params(
        ("wid" = Uuid, Path, description = "Workspace id"),
        ListResultDeliveriesQuery,
    ),
    security(("bearerAuth" = [])),
    responses(
        (status = 200, body = [ResultDelivery], description = "Result deliveries, newest change first; optional exact status filter"),
        (status = 400, description = "status is not pending, delivered, failed or skipped", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, response = Forbidden),
    )
)]
pub fn list_workspace_result_deliveries() {}

/// List a producer run's threads
#[utoipa::path(
    get,
    path = "/workspaces/{id}/run-threads",
    tag = "workspaces",
    params(
        ("id" = Uuid, Path, description = "Workspace id"),
        RunLineageQuery,
    ),
    security(("bearerAuth" = [])),
    responses(
        (status = 200, body = [Thread], description = "Threads sharing a producer parent_run_id"),
        (status = 400, response = BadRequest),
        (status = 403, response = Forbidden),
        (status = 404, response = NotFound),
    )
)]
pub fn list_run_threads() {}

/// Get a producer run's occupancy
#[utoipa::path(
    get,
    path = "/workspaces/{id}/run-occupancy",
    tag = "workspaces",
    params(
        ("id" = Uuid, Path, description = "Workspace id"),
        RunLineageQuery,
    ),
    security(("bearerAuth" = [])),
    responses(
        (status = 200, body = RunOccupancy, description = "Nested occupancy for a producer run"),
        (status = 400, response = BadRequest),
        (status = 403, response = Forbidden),
        (status = 404, response = NotFound),
    )
)]
pub fn get_run_occupancy() {}

/// Place a legal hold on a workspace
#[utoipa::path(post, path = "/workspaces/{id}/legal-holds", tag = "workspaces",
    params(("id" = Uuid, Path, description = "Workspace id")),
    request_body = PlaceLegalHold,
    security(("bearerAuth" = [])),
    responses(
        (status = 201, body = LegalHold, description = "A hold for one matter"),
        (status = 400, response = BadRequest),
        (status = 403, response = Forbidden),
        (status = 404, response = NotFound),
    ))]
pub fn place_legal_hold() {}

/// List a workspace's legal holds
#[utoipa::path(get, path = "/workspaces/{id}/legal-holds", tag = "workspaces",
    params(("id" = Uuid, Path, description = "Workspace id")),
    security(("bearerAuth" = [])),
    responses(
        (status = 200, body = [LegalHold], description = "The workspace's holds; empty when not held"),
        (status = 403, response = Forbidden),
    ))]
pub fn list_workspace_legal_holds() {}

/// Lift a legal hold
#[utoipa::path(delete, path = "/workspaces/{id}/legal-holds/{hold_id}", tag = "workspaces",
    params(
        ("id" = Uuid, Path, description = "Workspace id"),
        ("hold_id" = Uuid, Path, description = "Legal hold id"),
    ),
    security(("bearerAuth" = [])),
    responses(
        (status = 204, description = "Lifted; the last lift disposes of what the holds kept"),
        (status = 403, response = Forbidden),
        (status = 404, description = "No such hold on this workspace", body = ProblemDetails, content_type = "application/problem+json"),
    ))]
pub fn lift_legal_hold() {}

/// Read what a workspace's legal holds preserved
#[utoipa::path(get, path = "/workspaces/{id}/legal-holds/preserved", tag = "workspaces",
    params(("id" = Uuid, Path, description = "Workspace id")),
    security(("bearerAuth" = [])),
    responses(
        (status = 200, body = [PreservedMessage],
        description = "Messages withdrawn while held: last words and earlier versions. Each read is audited"),
        (status = 403, response = Forbidden),
    ))]
pub fn get_preserved_messages() {}

/// List legal holds across all workspaces
#[utoipa::path(get, path = "/operator/legal-holds", tag = "operator",
    security(("bearerAuth" = [])),
    responses(
        (status = 200, body = [LegalHold], description = "Active legal holds across all workspaces"),
        (status = 403, response = Forbidden),
    ))]
pub fn list_legal_holds() {}

/// Every workspace's usage for a UTC month, each meter against the instance's free allowance
#[utoipa::path(get, path = "/operator/usage-meters", tag = "operator",
    params(UsageMonthQuery),
    security(("bearerAuth" = [])),
    responses(
        (status = 200, body = [MonthlyUsage]),
        (status = 400, response = BadRequest),
        (status = 401, response = Unauthorized),
        (status = 403, response = Forbidden),
    ))]
pub fn list_operator_usage_meters() {}

/// Transfers to the credits receiving address that matched no top-up intent, newest first, for the operator to settle
#[utoipa::path(get, path = "/operator/credits/unmatched", tag = "operator",
    params(UnmatchedDepositsQuery),
    security(("bearerAuth" = [])),
    responses(
        (status = 200, body = [UnmatchedDeposit]),
        (status = 403, response = Forbidden),
    ))]
pub fn list_unmatched_credit_deposits() {}

/// Add credit to a workspace by hand, such as a deposit that matched no top-up; the note says why
#[utoipa::path(post, path = "/operator/workspaces/{id}/credits/grants", tag = "operator",
    params(("id" = Uuid, Path, description = "Workspace id")),
    request_body = CreditGrantRequest,
    security(("bearerAuth" = [])),
    responses(
        (status = 201, body = CreditEntry),
        (status = 403, response = Forbidden),
        (status = 404, response = NotFound),
    ))]
pub fn grant_workspace_credits() {}

/// Open another workspace and its first admin
#[utoipa::path(post, path = "/operator/workspaces", tag = "operator",
    request_body = ProvisionWorkspace,
    security(("bearerAuth" = [])),
    responses(
        (status = 201, description = "Workspace, its admin member, and a one-time admin token", body = ProvisionedWorkspace),
        (status = 400, response = BadRequest),
        (status = 401, response = Unauthorized),
        (status = 403, response = Forbidden),
    ))]
pub fn provision_workspace() {}

/// Open a review account for one provider
///
/// Makes a workspace of sample work for the reviewer of one directory or health check: a `#general` channel with the starter task, an admin, and two agents, with three tokens shown once that expire after `ttl_days`. The workspace never uses the instance's own GitHub, Slack or Linear credentials. Answers 503 when `MAIDAN_PUBLIC_ORIGIN` is not set, because the URLs it returns are built on it.
#[utoipa::path(post, path = "/operator/review-accounts", tag = "operator",
    request_body = MintReviewAccount,
    security(("bearerAuth" = [])),
    responses(
        (status = 201, description = "The workspace, its three tokens (shown once) and the URLs to connect with", body = MintedReviewAccount),
        (status = 400, response = BadRequest),
        (status = 401, response = Unauthorized),
        (status = 403, response = Forbidden),
    ))]
pub fn mint_review_account() {}

/// The suspension in force on a workspace
#[utoipa::path(get, path = "/operator/workspaces/{id}/suspension", tag = "operator",
    params(("id" = Uuid, Path, description = "Workspace id")),
    security(("bearerAuth" = [])),
    responses(
        (status = 200, body = WorkspaceSuspension),
        (status = 401, response = Unauthorized),
        (status = 403, response = Forbidden),
        (status = 404, response = NotFound),
    ))]
pub fn get_workspace_suspension() {}

/// Suspend a workspace: every credential of it is refused and its outbound and background work stops; its data is kept
#[utoipa::path(put, path = "/operator/workspaces/{id}/suspension", tag = "operator",
    params(("id" = Uuid, Path, description = "Workspace id")),
    request_body = SuspendWorkspace,
    security(("bearerAuth" = [])),
    responses(
        (status = 200, body = WorkspaceSuspension),
        (status = 400, response = BadRequest),
        (status = 401, response = Unauthorized),
        (status = 403, response = Forbidden),
        (status = 404, response = NotFound),
    ))]
pub fn suspend_workspace() {}

/// Erase a workspace as the operator, when its own admin cannot
#[utoipa::path(delete, path = "/operator/workspaces/{id}", tag = "operator",
    params(("id" = Uuid, Path, description = "Workspace id")),
    request_body = OperatorEraseWorkspace,
    security(("bearerAuth" = [])),
    responses(
        (status = 200, body = WorkspaceEraseResult),
        (status = 400, response = BadRequest),
        (status = 401, response = Unauthorized),
        (status = 403, response = Forbidden),
        (status = 404, response = NotFound),
        (status = 409, response = Conflict),
    ))]
pub fn operator_erase_workspace() {}

/// Lift a workspace's suspension
#[utoipa::path(delete, path = "/operator/workspaces/{id}/suspension", tag = "operator",
    params(("id" = Uuid, Path, description = "Workspace id")),
    security(("bearerAuth" = [])),
    responses(
        (status = 200, body = LiftedSuspension),
        (status = 401, response = Unauthorized),
        (status = 403, response = Forbidden),
    ))]
pub fn lift_workspace_suspension() {}

/// Get operator status
#[utoipa::path(get, path = "/operator/status", tag = "operator",
    security(("bearerAuth" = [])),
    responses(
        (status = 200, body = OperatorStatus,
        description = "Phase, readiness checks, search backfill, replica lag and queue depths; `Accept: text/html` returns the same as a page"),
        (status = 403, response = Forbidden),
    ))]
pub fn operator_status() {}

/// Set a workspace's WIP limit
#[utoipa::path(
    put,
    path = "/workspaces/{id}/wip-limit",
    tag = "workspaces",
    params(("id" = Uuid, Path, description = "Workspace id")),
    request_body = SetWipLimit,
    security(("bearerAuth" = [])),
    responses(
        (status = 200, body = WipLimitView, description = "The WIP limit (set or cleared)"),
        (status = 400, response = BadRequest),
        (status = 403, response = Forbidden),
    )
)]
pub fn set_wip_limit() {}

/// Get a workspace's WIP limit
#[utoipa::path(
    get,
    path = "/workspaces/{id}/wip-limit",
    tag = "workspaces",
    params(("id" = Uuid, Path, description = "Workspace id")),
    security(("bearerAuth" = [])),
    responses(
        (status = 200, body = WipLimitView, description = "The workspace WIP limit (null = unlimited)"),
        (status = 403, response = Forbidden),
    )
)]
pub fn get_wip_limit() {}

/// Set a workspace's approval policy
#[utoipa::path(
    put,
    path = "/workspaces/{id}/approval-policy",
    tag = "workspaces",
    params(("id" = Uuid, Path, description = "Workspace id")),
    request_body = SetApprovalPolicy,
    security(("bearerAuth" = [])),
    responses(
        (status = 200, body = ApprovalPolicy, description = "The confirmation threshold and link lifetime now in force"),
        (status = 400, description = "An unknown risk, or a link lifetime outside 60–3600 seconds", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Requires token:admin", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub fn set_approval_policy() {}

/// Get a workspace's approval policy
#[utoipa::path(
    get,
    path = "/workspaces/{id}/approval-policy",
    tag = "workspaces",
    params(("id" = Uuid, Path, description = "Workspace id")),
    security(("bearerAuth" = [])),
    responses(
        (status = 200, body = ApprovalPolicy, description = "The lowest gate risk at which a model's accept through approval_decide needs a person to confirm it, and how long its confirmation link lives"),
        (status = 403, response = Forbidden),
    )
)]
pub fn get_approval_policy() {}

/// Set a workspace's delegation policy
#[utoipa::path(
    put,
    path = "/workspaces/{id}/delegation-policy",
    tag = "workspaces",
    params(("id" = Uuid, Path, description = "Workspace id")),
    request_body = SetDelegationPolicy,
    security(("bearerAuth" = [])),
    responses(
        (status = 200, body = DelegationPolicy, description = "The grant ceiling now in force"),
        (status = 400, description = "Ceiling outside 1–3650 days", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Requires token:admin", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub fn set_delegation_policy() {}

/// Get a workspace's delegation policy
#[utoipa::path(
    get,
    path = "/workspaces/{id}/delegation-policy",
    tag = "workspaces",
    params(("id" = Uuid, Path, description = "Workspace id")),
    security(("bearerAuth" = [])),
    responses(
        (status = 200, body = DelegationPolicy, description = "The longest a delegation grant may live"),
        (status = 403, response = Forbidden),
    )
)]
pub fn get_delegation_policy() {}

/// Set a workspace's retention
#[utoipa::path(
    put,
    path = "/workspaces/{id}/retention",
    tag = "workspaces",
    params(("id" = Uuid, Path, description = "Workspace id")),
    request_body = RetentionDays,
    security(("bearerAuth" = [])),
    responses(
        (status = 200, body = RetentionPolicy, description = "The workspace's retention, the instance's, and what is pruned in effect"),
        (status = 400, description = "Days outside 1–3650, or longer than the instance keeps that kind of row; a media quota below 1 or above the instance's", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Requires token:admin", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub fn set_retention_policy() {}

/// Get a workspace's retention
#[utoipa::path(
    get,
    path = "/workspaces/{id}/retention",
    tag = "workspaces",
    params(("id" = Uuid, Path, description = "Workspace id")),
    security(("bearerAuth" = [])),
    responses(
        (status = 200, body = RetentionPolicy, description = "The workspace's retention, the instance's, and what is pruned in effect"),
        (status = 403, response = Forbidden),
    )
)]
pub fn get_retention_policy() {}

/// Get a member's work in progress
#[utoipa::path(
    get,
    path = "/members/{id}/wip",
    tag = "threads",
    params(("id" = Uuid, Path, description = "Member id")),
    security(("bearerAuth" = [])),
    responses(
        (status = 200, body = MemberWipView, description = "The member's live-claim count vs the workspace limit"),
        (status = 403, response = Forbidden),
        (status = 404, response = NotFound),
    )
)]
pub fn get_member_wip() {}

/// Get the caller's identity
#[utoipa::path(
    get,
    path = "/me",
    tag = "workspaces",
    security(("bearerAuth" = [])),
    responses(
        (status = 200, body = WhoAmI),
        (status = 403, response = Forbidden),
    )
)]
pub fn get_me() {}

/// List a workspace's glossary terms
#[utoipa::path(
    get,
    path = "/workspaces/{wid}/glossary",
    tag = "workspaces",
    params(("wid" = Uuid, Path, description = "Workspace id")),
    security(("bearerAuth" = [])),
    responses(
        (status = 200, body = Vec<GlossaryTerm>, description = "All defined terms, ordered by term"),
        (status = 403, response = Forbidden),
        (status = 404, response = NotFound),
    )
)]
pub fn list_glossary_terms() {}

/// Define a glossary term
#[utoipa::path(
    put,
    path = "/workspaces/{wid}/glossary/{term}",
    tag = "workspaces",
    params(
        ("wid" = Uuid, Path, description = "Workspace id"),
        ("term" = String, Path, description = "The term being defined")
    ),
    request_body = SetGlossaryTerm,
    security(("bearerAuth" = [])),
    responses(
        (status = 200, body = GlossaryTerm, description = "The defined term (upserted)"),
        (status = 400, response = BadRequest),
        (status = 403, response = Forbidden),
        (status = 404, response = NotFound),
    )
)]
pub fn set_glossary_term() {}

/// Get a glossary term
#[utoipa::path(
    get,
    path = "/workspaces/{wid}/glossary/{term}",
    tag = "workspaces",
    params(
        ("wid" = Uuid, Path, description = "Workspace id"),
        ("term" = String, Path, description = "The term to look up")
    ),
    security(("bearerAuth" = [])),
    responses(
        (status = 200, body = GlossaryTerm),
        (status = 403, response = Forbidden),
        (status = 404, description = "No such term is defined", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub fn get_glossary_term() {}

/// Delete a glossary term
#[utoipa::path(
    delete,
    path = "/workspaces/{wid}/glossary/{term}",
    tag = "workspaces",
    params(
        ("wid" = Uuid, Path, description = "Workspace id"),
        ("term" = String, Path, description = "The term to remove")
    ),
    security(("bearerAuth" = [])),
    responses(
        (status = 204, description = "Removed"),
        (status = 403, response = Forbidden),
        (status = 404, description = "No such term is defined", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub fn delete_glossary_term() {}

/// List a member's assigned threads
#[utoipa::path(
    get,
    path = "/members/{id}/assigned-threads",
    tag = "threads",
    params(("id" = Uuid, Path, description = "Member id")),
    security(("bearerAuth" = [])),
    responses(
        (status = 200, body = Vec<Thread>, description = "Threads assigned to the member"),
        (status = 403, response = Forbidden),
        (status = 404, response = NotFound),
    )
)]
pub fn list_assigned_threads() {}

/// Claim the next ready thread in a channel
#[utoipa::path(
    post,
    path = "/channels/{cid}/threads/claim-next",
    tag = "threads",
    params(("cid" = Uuid, Path, description = "Channel id")),
    request_body = ClaimNextThread,
    security(("bearerAuth" = [])),
    responses(
        (status = 200, body = ClaimedThread, description = "The claimed thread plus a content-addressed pin, or null when the channel has no claimable work"),
        (status = 400, response = BadRequest),
        (status = 403, response = Forbidden),
        (status = 404, response = NotFound),
    )
)]
pub fn claim_next_thread() {}

/// Claim the next ready thread anywhere in a workspace
#[utoipa::path(
    post,
    path = "/workspaces/{wid}/threads/claim-next",
    tag = "threads",
    params(("wid" = Uuid, Path, description = "Workspace id")),
    request_body = ClaimNextThread,
    security(("bearerAuth" = [])),
    responses(
        (status = 200, body = ClaimedThread, description = "The claimed thread plus a content-addressed pin, or null when no channel the caller may read has claimable work. The channel route's filters, order and lease apply; a private channel's threads go only to its members, a DM's only to its participants"),
        (status = 400, response = BadRequest),
        (status = 403, response = Forbidden),
    )
)]
pub fn claim_next_workspace_thread() {}

/// Renew a claim
///
/// Only the holder of the live lease renews. A lease that expired is lost,
/// even before the reaper frees it or another claimer takes the thread, as is
/// one that was taken over or released: 409 `claim-lost`, and the caller
/// should stop the work.
#[utoipa::path(
    post,
    path = "/threads/{id}/claim/renew",
    tag = "threads",
    params(("id" = Uuid, Path, description = "Thread id")),
    request_body = RenewClaim,
    security(("bearerAuth" = [])),
    responses(
        (status = 200, body = Thread, description = "Lease extended (current assignee only)"),
        (status = 400, response = BadRequest),
        (status = 403, response = Forbidden),
        (status = 404, response = NotFound),
        (status = 409, response = Conflict),
    )
)]
pub fn renew_claim() {}

/// Acknowledge a claim
///
/// Only the holder of the live lease acknowledges. A lease that expired, was
/// taken over or was released answers 409 `claim-lost`, as a renewal does,
/// and the caller should stop the work. During the boot grace after a server
/// starts, a lapsed lease whose holder and token still match is accepted.
/// 404 means the thread does not exist.
#[utoipa::path(
    post,
    path = "/threads/{id}/claim/acknowledge",
    tag = "threads",
    params(("id" = Uuid, Path, description = "Thread id")),
    request_body = AcknowledgeClaim,
    security(("bearerAuth" = [])),
    responses(
        (status = 200, body = Thread, description = "Working clock started (current holder with the matching fencing token)"),
        (status = 400, response = BadRequest),
        (status = 403, response = Forbidden),
        (status = 404, response = NotFound),
        (status = 409, response = Conflict),
    )
)]
pub fn acknowledge_claim() {}

/// Leave a checkpoint on a claim
///
/// A short note of where the work stands, for whoever holds the task next. The
/// next claim answer, the thread read and the context pack carry it as
/// `checkpoint`, marked as the writer's own words and not evidence. Send the
/// whole checkpoint each time: it replaces the last one. It outlives the
/// claim, so work a lapsed lease would have lost can be picked up. Only the
/// holder of the live lease writes one; any other caller gets 409
/// `claim-lost`, as for a renewal. At least one field must say something.
#[utoipa::path(
    post,
    path = "/threads/{id}/claim/checkpoint",
    tag = "threads",
    params(("id" = Uuid, Path, description = "Thread id")),
    request_body = CheckpointClaim,
    security(("bearerAuth" = [])),
    responses(
        (status = 200, body = ClaimCheckpoint, description = "The checkpoint as stored (current holder with the matching fencing token)"),
        (status = 400, response = BadRequest),
        (status = 403, response = Forbidden),
        (status = 404, response = NotFound),
        (status = 409, response = Conflict),
    )
)]
pub fn checkpoint_claim() {}

/// Answer an agent's question
///
/// A person answers the question an agent asked on the thread: `option` picks
/// one of its `options` by place, from 0; `text` is their own words; either
/// or both. The answer is posted on the thread as the person's message, the
/// agent's wait ends, and the thread's `question` carries the answer to
/// whoever holds the task. Only a person acting for themselves answers. A
/// question that was taken back, replaced or already answered gets 409.
#[utoipa::path(
    post,
    path = "/threads/{id}/question/answer",
    tag = "threads",
    params(("id" = Uuid, Path, description = "Thread id")),
    request_body = AnswerQuestionRequest,
    security(("bearerAuth" = [])),
    responses(
        (status = 200, body = ThreadQuestion, description = "The question with its answer"),
        (status = 400, response = BadRequest),
        (status = 403, response = Forbidden),
        (status = 404, response = NotFound),
        (status = 409, response = Conflict),
    )
)]
pub fn answer_thread_question() {}

/// Release a claim
///
/// Only the holder of the live lease releases. A lease that expired, was
/// taken over or was released already answers 409 `claim-lost`, as a renewal
/// does. During the boot grace after a server starts, a lapsed lease whose
/// holder and token still match is accepted. 404 means the thread does not
/// exist.
#[utoipa::path(
    post,
    path = "/threads/{id}/claim/release",
    tag = "threads",
    params(("id" = Uuid, Path, description = "Thread id")),
    request_body = ReleaseClaim,
    security(("bearerAuth" = [])),
    responses(
        (status = 200, body = Thread, description = "Claim released back to the queue (current holder with the matching fencing token), its `decline` recorded with it"),
        (status = 400, response = BadRequest),
        (status = 403, response = Forbidden),
        (status = 404, response = NotFound),
        (status = 409, response = Conflict),
    )
)]
pub fn release_claim() {}

/// List a workspace's audit events
#[utoipa::path(
    get,
    path = "/workspaces/{wid}/audit",
    tag = "workspaces",
    params(
        ("wid" = Uuid, Path, description = "Workspace id"),
        ListAuditQuery,
    ),
    security(("bearerAuth" = [])),
    responses(
        (status = 200, body = Vec<AuditEvent>),
        (status = 403, response = Forbidden),
    )
)]
pub fn list_workspace_audit() {}

/// Get a workspace's context pack
#[utoipa::path(
    get,
    path = "/workspaces/{wid}/context",
    tag = "workspaces",
    params(
        ("wid" = Uuid, Path, description = "Workspace id"),
        WorkspaceContextQuery,
    ),
    security(("bearerAuth" = [])),
    responses(
        (status = 200, body = WorkspaceContext),
        (status = 403, response = Forbidden),
        (status = 404, response = NotFound),
    )
)]
pub fn get_workspace_context() {}

/// List a workspace's quarantined outbox entries
#[utoipa::path(
    get,
    path = "/workspaces/{wid}/outbox/quarantined",
    params(("wid" = Uuid, Path, description = "Workspace id"), crate::routes::QuarantinedOutboxQuery),
    tag = "workspaces",
    security(("bearerAuth" = [])),
    responses(
        (status = 200, description = "Quarantined outbox rows"),
        (status = 400, response = BadRequest),
        (status = 403, response = Forbidden),
    )
)]
pub fn list_quarantined_outbox() {}

/// Replay a quarantined outbox entry
#[utoipa::path(
    post,
    path = "/workspaces/{wid}/outbox/{oid}/replay",
    tag = "workspaces",
    params(
        ("wid" = Uuid, Path, description = "Workspace id"),
        ("oid" = i64, Path, description = "Outbox row id"),
    ),
    security(("bearerAuth" = [])),
    responses(
        (status = 200, description = "Replay accepted"),
        (status = 400, response = BadRequest),
        (status = 403, response = Forbidden),
    )
)]
pub fn replay_quarantined_outbox() {}

/// Register an app
#[utoipa::path(
    post,
    path = "/workspaces/{wid}/apps",
    tag = "apps",
    params(("wid" = Uuid, Path, description = "Workspace id")),
    request_body = RegisterApp,
    security(("bearerAuth" = [])),
    responses(
        (status = 201, description = "App registered"),
        (status = 400, response = BadRequest),
        (status = 403, response = Forbidden),
        (status = 404, response = NotFound),
    )
)]
pub fn register_app() {}

/// List a workspace's registered apps
#[utoipa::path(
    get,
    path = "/workspaces/{wid}/apps",
    tag = "apps",
    params(("wid" = Uuid, Path, description = "Workspace id")),
    security(("bearerAuth" = [])),
    responses(
        (status = 200, description = "Installed apps"),
        (status = 403, response = Forbidden),
    )
)]
pub fn list_apps() {}

/// Install an app
///
/// Re-installing an app whose installation was revoked reuses its bot member
/// (same id, handle and history) with the new `granted_capabilities`; revoke
/// and re-install is how an installation's grants change. Writes an
/// `app_installation.install` audit row in the same transaction.
#[utoipa::path(
    post,
    path = "/workspaces/{wid}/apps/{app_id}/install",
    params(("wid" = Uuid, Path, description = "Workspace id"), ("app_id" = Uuid, Path, description = "App id")),
    request_body = InstallApp,
    tag = "apps",
    security(("bearerAuth" = [])),
    responses(
        (status = 201, description = "App installed"),
        (status = 400, response = BadRequest),
        (status = 403, response = Forbidden),
        (status = 404, response = NotFound),
        (status = 409, response = Conflict),
    )
)]
pub fn install_app() {}

/// Authorize an app installation
#[utoipa::path(
    post,
    path = "/workspaces/{wid}/apps/{app_id}/oauth/authorize",
    params(("wid" = Uuid, Path, description = "Workspace id"), ("app_id" = Uuid, Path, description = "App id")),
    request_body = crate::app_oauth::AuthorizeAppInstall,
    tag = "apps",
    security(("bearerAuth" = [])),
    responses(
        (status = 200, description = "Authorization URL or redirect"),
        (status = 400, response = BadRequest),
        (status = 403, response = Forbidden),
        (status = 404, response = NotFound),
    )
)]
pub fn authorize_app_install() {}

/// List a workspace's app installations
#[utoipa::path(
    get,
    path = "/workspaces/{wid}/app-installations",
    params(("wid" = Uuid, Path, description = "Workspace id")),
    tag = "apps",
    security(("bearerAuth" = [])),
    responses(
        (status = 200, description = "Installations"),
        (status = 403, response = Forbidden),
    )
)]
pub fn list_app_installations() {}

/// Revoke an app installation
#[utoipa::path(
    delete,
    path = "/workspaces/{wid}/app-installations/{iid}",
    params(("wid" = Uuid, Path, description = "Workspace id"), ("iid" = Uuid, Path, description = "App installation id")),
    tag = "apps",
    security(("bearerAuth" = [])),
    responses(
        (status = 204, description = "Revoked"),
        (status = 403, response = Forbidden),
        (status = 404, response = NotFound),
    )
)]
pub fn revoke_app_installation() {}

/// Mint a token for an app installation
#[utoipa::path(
    post,
    path = "/workspaces/{wid}/app-installations/{iid}/tokens",
    params(("wid" = Uuid, Path, description = "Workspace id"), ("iid" = Uuid, Path, description = "App installation id")),
    request_body = MintAppToken,
    tag = "apps",
    security(("bearerAuth" = [])),
    responses(
        (status = 201, body = MintApiTokenResponse),
        (status = 400, response = BadRequest),
        (status = 403, response = Forbidden),
        (status = 404, response = NotFound),
    )
)]
pub fn mint_app_token() {}

/// Open a direct-message conversation
#[utoipa::path(
    post,
    path = "/workspaces/{wid}/dm",
    params(("wid" = Uuid, Path, description = "Workspace id")),
    tag = "dm",
    security(("bearerAuth" = [])),
    request_body = crate::dm::OpenDmBody,
    responses(
        (status = 201, description = "DM conversation"),
        (status = 400, response = BadRequest),
        (status = 403, response = Forbidden),
        (status = 404, response = NotFound),
        (status = 409, response = Conflict),
    )
)]
pub fn open_dm_conversation() {}

/// List a workspace's direct-message conversations
#[utoipa::path(
    get,
    path = "/workspaces/{wid}/dm",
    params(("wid" = Uuid, Path, description = "Workspace id"), crate::dm::DmMemberQuery),
    tag = "dm",
    security(("bearerAuth" = [])),
    responses(
        (status = 200, description = "DM conversations"),
        (status = 403, response = Forbidden),
    )
)]
pub fn list_dm_conversations() {}

/// Get a direct-message conversation
#[utoipa::path(
    get,
    path = "/dm/{id}",
    params(("id" = Uuid, Path, description = "DM conversation id")),
    tag = "dm",
    security(("bearerAuth" = [])),
    responses(
        (status = 200, description = "DM conversation"),
        (status = 403, response = Forbidden),
        (status = 404, response = NotFound),
    )
)]
pub fn get_dm_conversation() {}

/// Post a direct message
#[utoipa::path(
    post,
    path = "/dm/{id}/messages",
    params(("id" = Uuid, Path, description = "DM conversation id")),
    tag = "dm",
    security(("bearerAuth" = [])),
    request_body = PostDmMessage,
    responses(
        (status = 201, body = Message),
        (status = 403, response = Forbidden),
        (status = 404, response = NotFound),
        (status = 409, response = Conflict),
    )
)]
pub fn post_dm_message() {}

/// List a direct-message conversation's messages
#[utoipa::path(
    get,
    path = "/dm/{id}/messages",
    params(("id" = Uuid, Path, description = "DM conversation id"), ListMessagesQuery),
    tag = "dm",
    security(("bearerAuth" = [])),
    responses(
        (status = 200, body = Vec<Message>),
        (status = 403, response = Forbidden),
        (status = 404, response = NotFound),
    )
)]
pub fn list_dm_messages() {}

/// Open a group direct-message conversation
#[utoipa::path(
    post,
    path = "/workspaces/{wid}/group-dms",
    params(("wid" = Uuid, Path, description = "Workspace id")),
    tag = "dm",
    security(("bearerAuth" = [])),
    request_body = OpenGroupDmBody,
    responses(
        (status = 201, body = GroupDmConversation),
        (status = 400, response = BadRequest),
        (status = 403, response = Forbidden),
        (status = 404, response = NotFound),
        (status = 409, response = Conflict),
    )
)]
pub fn open_group_dm() {}

/// List a workspace's group direct-message conversations
#[utoipa::path(
    get,
    path = "/workspaces/{wid}/group-dms",
    tag = "dm",
    security(("bearerAuth" = [])),
    params(("wid" = Uuid, Path, description = "Workspace id"), ("member_id" = uuid::Uuid, Query, description = "Member whose group conversations are listed")),
    responses(
        (status = 200, body = Vec<GroupDmConversation>),
        (status = 403, response = Forbidden),
    )
)]
pub fn list_group_dms() {}

/// Get a group direct-message conversation
#[utoipa::path(
    get,
    path = "/group-dms/{id}",
    params(("id" = Uuid, Path, description = "Group DM id")),
    tag = "dm",
    security(("bearerAuth" = [])),
    responses(
        (status = 200, body = GroupDmConversation),
        (status = 403, response = Forbidden),
        (status = 404, response = NotFound),
    )
)]
pub fn get_group_dm() {}

/// Post to a group direct-message conversation
#[utoipa::path(
    post,
    path = "/group-dms/{id}/messages",
    params(("id" = Uuid, Path, description = "Group DM id")),
    tag = "dm",
    security(("bearerAuth" = [])),
    request_body = PostDmMessage,
    responses(
        (status = 201, body = Message),
        (status = 403, response = Forbidden),
        (status = 404, response = NotFound),
        (status = 409, response = Conflict),
    )
)]
pub fn post_group_dm_message() {}

/// Purge a message
#[utoipa::path(
    delete,
    path = "/messages/{id}/purge",
    params(("id" = Uuid, Path, description = "Message id")),
    tag = "messages",
    security(("bearerAuth" = [])),
    responses(
        (status = 204, description = "Purged"),
        (status = 403, response = Forbidden),
        (status = 404, response = NotFound),
        (status = 409, description = "The workspace is under legal hold", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub fn purge_message() {}

/// List dead-lettered automation deliveries
#[utoipa::path(
    get,
    path = "/workspaces/{wid}/automation/dlq",
    params(("wid" = Uuid, Path, description = "Workspace id")),
    tag = "automation",
    security(("bearerAuth" = [])),
    responses(
        (status = 200, description = "Dead-letter deliveries"),
        (status = 403, response = Forbidden),
    )
)]
pub fn list_automation_dlq() {}

/// List automation deliveries
#[utoipa::path(
    get,
    path = "/workspaces/{wid}/automation/deliveries",
    params(("wid" = Uuid, Path, description = "Workspace id"), crate::automation_deliveries::ListAutomationDeliveriesQuery),
    tag = "automation",
    security(("bearerAuth" = [])),
    responses(
        (status = 200, description = "Automation deliveries"),
        (status = 403, response = Forbidden),
    )
)]
pub fn list_automation_deliveries() {}

/// Get an automation delivery
#[utoipa::path(
    get,
    path = "/workspaces/{wid}/automation/deliveries/{did}",
    params(("wid" = Uuid, Path, description = "Workspace id"), ("did" = i64, Path, description = "Delivery id")),
    tag = "automation",
    security(("bearerAuth" = [])),
    responses(
        (status = 200, description = "Delivery row"),
        (status = 403, response = Forbidden),
        (status = 404, response = NotFound),
    )
)]
pub fn get_automation_delivery() {}

/// Replay an automation delivery
#[utoipa::path(
    post,
    path = "/workspaces/{wid}/automation/deliveries/{did}/replay",
    params(("wid" = Uuid, Path, description = "Workspace id"), ("did" = i64, Path, description = "Delivery id")),
    tag = "automation",
    security(("bearerAuth" = [])),
    responses(
        (status = 200, description = "Replay enqueued"),
        (status = 403, response = Forbidden),
        (status = 404, response = NotFound),
    )
)]
pub fn replay_automation_delivery() {}

/// List webhook and automation deliveries
#[utoipa::path(
    get,
    path = "/workspaces/{wid}/deliveries",
    params(("wid" = Uuid, Path, description = "Workspace id"), crate::delivery_ops::ListDeliveriesQuery),
    tag = "operator",
    security(("bearerAuth" = [])),
    responses(
        (status = 200, description = "Webhook + automation deliveries"),
        (status = 400, response = BadRequest),
        (status = 403, response = Forbidden),
    )
)]
pub fn list_unified_deliveries() {}

/// Get a webhook or automation delivery
#[utoipa::path(
    get,
    path = "/workspaces/{wid}/deliveries/{did}",
    params(("wid" = Uuid, Path, description = "Workspace id"), ("did" = i64, Path, description = "Delivery id"), crate::delivery_ops::DeliveryKindQuery),
    tag = "operator",
    security(("bearerAuth" = [])),
    responses(
        (status = 200, description = "Delivery row"),
        (status = 400, response = BadRequest),
        (status = 403, response = Forbidden),
        (status = 404, response = NotFound),
    )
)]
pub fn get_unified_delivery() {}

/// Replay a webhook or automation delivery
#[utoipa::path(
    post,
    path = "/workspaces/{wid}/deliveries/{did}/replay",
    params(("wid" = Uuid, Path, description = "Workspace id"), ("did" = i64, Path, description = "Delivery id"), crate::delivery_ops::DeliveryKindQuery),
    tag = "operator",
    security(("bearerAuth" = [])),
    responses(
        (status = 200, description = "Replay enqueued"),
        (status = 400, response = BadRequest),
        (status = 403, response = Forbidden),
        (status = 404, response = NotFound),
    )
)]
pub fn replay_unified_delivery() {}

/// List audit events across all workspaces
#[utoipa::path(
    get,
    path = "/operator/audit",
    tag = "operator",
    params(("limit" = Option<i64>, Query, description = "Max events (default 50, clamped 1..=500)")),
    security(("bearerAuth" = [])),
    responses(
        (status = 200, description = "Audit events across all workspaces"),
        (status = 403, description = "Missing audit:read-global capability", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub fn list_global_audit() {}

/// Join the waitlist
///
/// Public and unauthenticated: an address, what the visitor would use
/// Maidan for, and an explicit consent. The answer is the same whether the
/// address was already waiting, so the list cannot be probed for who is on
/// it. Rate limited per address and per email domain.
#[utoipa::path(
    post,
    path = "/waitlist",
    tag = "operator",
    request_body = JoinWaitlistRequest,
    security(()),
    responses(
        (status = 201, description = "Waiting; the same answer for an address already on the list"),
        (status = 400, response = BadRequest),
        (status = 403, description = "A browser posted the join from another site", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Sign-up is not enabled on this instance", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 429, description = "Rate limited for this address or this email domain", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub fn join_waitlist() {}

/// List the waitlist
#[utoipa::path(
    get,
    path = "/operator/waitlist",
    tag = "operator",
    security(("bearerAuth" = [])),
    responses(
        (status = 200, body = Vec<WaitlistEntryView>, description = "Every waitlist entry, oldest first; invite hashes are never shown"),
        (status = 403, description = "Missing operator:global capability", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Sign-up is not enabled on this instance", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub fn list_waitlist() {}

/// Export the waitlist as CSV
#[utoipa::path(
    get,
    path = "/operator/waitlist/export",
    tag = "operator",
    security(("bearerAuth" = [])),
    responses(
        (status = 200, description = "The waitlist as a CSV download", content_type = "text/csv"),
        (status = 403, description = "Missing operator:global capability", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Sign-up is not enabled on this instance", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub fn export_waitlist() {}

/// Turn a waitlist entry into an invite
///
/// Mints the invite token and shows it exactly once; only its hash is
/// stored. The invite is bound to the entry's address and lasts 30 days.
/// Minting again replaces the previous invite.
#[utoipa::path(
    post,
    path = "/operator/waitlist/{id}/invite",
    tag = "operator",
    params(("id" = Uuid, Path, description = "Waitlist entry id")),
    security(("bearerAuth" = [])),
    responses(
        (status = 200, body = InviteMintedView, description = "The entry, now invited, with the invite token shown once"),
        (status = 403, description = "Missing operator:global capability", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "No such entry, or sign-up is not enabled on this instance", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "The entry already signed up", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub fn invite_waitlist_entry() {}

/// Start an embeddings reindex
#[utoipa::path(
    post,
    path = "/operator/reindex-embeddings",
    tag = "operator",
    request_body = StartReindexEmbeddings,
    security(("bearerAuth" = [])),
    responses(
        (status = 202, description = "Reindex job accepted", body = ReindexJob),
        (status = 403, response = Forbidden),
        (status = 404, response = NotFound),
    )
)]
pub fn start_reindex_embeddings() {}

/// Get an embeddings reindex job
#[utoipa::path(
    get,
    path = "/operator/reindex-embeddings/{job_id}",
    tag = "operator",
    params(("job_id" = Uuid, Path, description = "Reindex job id")),
    security(("bearerAuth" = [])),
    responses(
        (status = 200, description = "Job status", body = ReindexJob),
        (status = 403, response = Forbidden),
        (status = 404, description = "Unknown job", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub fn get_reindex_embeddings_job() {}

/// List dead-lettered mail
#[utoipa::path(
    get,
    path = "/operator/mail/dead",
    tag = "operator",
    params(("limit" = Option<i64>, Query, description = "Max entries (default 100, clamped 1..=500)")),
    security(("bearerAuth" = [])),
    responses(
        (status = 200, description = "Dead-lettered notification emails, newest first"),
        (status = 403, description = "Missing token:admin capability", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub fn list_dead_mail() {}

/// Requeue dead-lettered mail
#[utoipa::path(
    post,
    path = "/operator/mail/dead/{id}/requeue",
    tag = "operator",
    params(("id" = Uuid, Path, description = "Dead mail-outbox entry id")),
    security(("bearerAuth" = [])),
    responses(
        (status = 204, description = "Requeued for another delivery attempt"),
        (status = 403, response = Forbidden),
        (status = 404, description = "No dead entry with that id", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub fn requeue_dead_mail() {}

/// List dead-lettered projector deliveries
#[utoipa::path(
    get,
    path = "/operator/egress/dead",
    tag = "operator",
    params(("limit" = Option<i64>, Query, description = "Max entries (default 100, clamped 1..=500)")),
    security(("bearerAuth" = [])),
    responses(
        (status = 200, description = "Dead-lettered projector deliveries, newest first", body = Vec<DeadEgress>),
        (status = 403, description = "Missing token:admin capability", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub fn list_dead_egress() {}

/// Requeue a dead-lettered projector delivery
#[utoipa::path(
    post,
    path = "/operator/egress/dead/{id}/requeue",
    tag = "operator",
    params(("id" = Uuid, Path, description = "Dead egress-outbox entry id")),
    security(("bearerAuth" = [])),
    responses(
        (status = 204, description = "Requeued for another delivery attempt"),
        (status = 403, response = Forbidden),
        (status = 404, description = "No dead entry with that id", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub fn requeue_dead_egress() {}

/// Allow an egress target
#[utoipa::path(
    post,
    path = "/workspaces/{wid}/egress-targets",
    tag = "integrations",
    params(("wid" = Uuid, Path, description = "Workspace id")),
    request_body = AllowEgressTarget,
    security(("bearerAuth" = [])),
    responses(
        (status = 201, description = "Destination blessed (idempotent: a re-bless returns the existing entry)", body = AllowedEgressTarget),
        (status = 400, description = "Selector is a name rather than an id (a Slack #name, or owner/name#123)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Missing token:admin capability", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub fn allow_egress_target() {}

/// List a workspace's egress targets
#[utoipa::path(
    get,
    path = "/workspaces/{wid}/egress-targets",
    tag = "integrations",
    params(("wid" = Uuid, Path, description = "Workspace id")),
    security(("bearerAuth" = [])),
    responses(
        (status = 200, description = "Blessed destinations; empty (the default) means deliver nowhere", body = Vec<AllowedEgressTarget>),
        (status = 403, description = "Missing token:admin capability", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub fn list_egress_targets() {}

/// Revoke an egress target
#[utoipa::path(
    delete,
    path = "/workspaces/{wid}/egress-targets/{tid}",
    tag = "integrations",
    params(
        ("wid" = Uuid, Path, description = "Workspace id"),
        ("tid" = Uuid, Path, description = "Allowlist entry id"),
    ),
    security(("bearerAuth" = [])),
    responses(
        (status = 204, description = "Blessing revoked"),
        (status = 403, response = Forbidden),
        (status = 404, description = "This workspace has no such entry", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub fn revoke_egress_target() {}

/// Link a Slack channel to a thread
#[utoipa::path(
    post,
    path = "/workspaces/{wid}/slack-links",
    tag = "integrations",
    params(("wid" = Uuid, Path, description = "Workspace id")),
    request_body = LinkSlackChannel,
    security(("bearerAuth" = [])),
    responses(
        (status = 201, body = SlackChannelLink),
        (status = 400, response = BadRequest),
        (status = 403, response = Forbidden),
        (status = 404, response = NotFound),
    )
)]
pub fn link_slack_channel() {}

/// List a workspace's Slack links
#[utoipa::path(
    get,
    path = "/workspaces/{wid}/slack-links",
    tag = "integrations",
    params(("wid" = Uuid, Path, description = "Workspace id")),
    security(("bearerAuth" = [])),
    responses(
        (status = 200, body = Vec<SlackChannelLink>),
        (status = 403, response = Forbidden),
    )
)]
pub fn list_slack_channel_links() {}

/// Unlink a Slack channel
#[utoipa::path(
    delete,
    path = "/workspaces/{wid}/slack-links/{slack_channel_id}",
    tag = "integrations",
    params(
        ("wid" = Uuid, Path, description = "Workspace id"),
        ("slack_channel_id" = String, Path, description = "Slack channel id")
    ),
    security(("bearerAuth" = [])),
    responses(
        (status = 204, description = "Unlinked"),
        (status = 403, response = Forbidden),
        (status = 404, description = "No such link", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub fn unlink_slack_channel() {}

/// Link a GitHub issue to a thread
#[utoipa::path(
    post,
    path = "/workspaces/{wid}/github-links",
    tag = "integrations",
    params(("wid" = Uuid, Path, description = "Workspace id")),
    request_body = LinkGithubIssue,
    security(("bearerAuth" = [])),
    responses(
        (status = 201, body = GithubIssueLink),
        (status = 400, response = BadRequest),
        (status = 403, response = Forbidden),
        (status = 404, response = NotFound),
    )
)]
pub fn link_github_issue() {}

/// List a workspace's GitHub links
#[utoipa::path(
    get,
    path = "/workspaces/{wid}/github-links",
    tag = "integrations",
    params(("wid" = Uuid, Path, description = "Workspace id")),
    security(("bearerAuth" = [])),
    responses(
        (status = 200, body = Vec<GithubIssueLink>),
        (status = 403, response = Forbidden),
    )
)]
pub fn list_github_issue_links() {}

/// Unlink a GitHub issue
#[utoipa::path(
    delete,
    path = "/workspaces/{wid}/github-links",
    tag = "integrations",
    params(("wid" = Uuid, Path, description = "Workspace id"), UnlinkGithubQuery),
    security(("bearerAuth" = [])),
    responses(
        (status = 204, description = "Unlinked"),
        (status = 400, response = BadRequest),
        (status = 403, response = Forbidden),
        (status = 404, description = "No such link", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub fn unlink_github_issue() {}

/// Flip a draft agent pull request to ready for review (mark-ready app only)
#[utoipa::path(
    post,
    path = "/operator/github/mark-ready",
    tag = "operator",
    request_body = crate::routes::MarkReadyRequest,
    security(("bearerAuth" = [])),
    responses(
        (status = 200, description = "Flip attempted; `marked_ready` says whether the PR is now ready", body = crate::routes::MarkReadyResponse),
        (status = 400, description = "Bad repo or pull number", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Not the mark-ready app, or the PR fails the change-flow guards", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "No such pull request", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "The pull request's task is closed or archived (type `thread-ended`)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 410, description = "The pull request's task is gone (type `gone`)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 502, description = "GitHub is unreachable or errored", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub fn mark_pull_ready() {}

/// Label a ready agent pull request for its repository's merge queue (mark-ready app only)
#[utoipa::path(
    post,
    path = "/operator/github/enqueue",
    tag = "operator",
    request_body = crate::routes::EnqueueRequest,
    security(("bearerAuth" = [])),
    responses(
        (status = 200, description = "The pull request carries the merge-queue label; `already` says it carried it before this call, which changed nothing", body = crate::routes::EnqueueResponse),
        (status = 400, description = "Bad repo or pull number", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Not the mark-ready app, no label for the repository, or the PR fails a guard (draft, fork, base, allowlist, or a head that is not the delivered commit)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "No such pull request", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "The pull request's task is closed or archived (type `thread-ended`)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 410, description = "The pull request's task is gone (type `gone`)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 502, description = "GitHub is unreachable or errored", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub fn enqueue_pull() {}

/// Whether a pull request carries its repository's merge-queue label (mark-ready app only)
#[utoipa::path(
    get,
    path = "/operator/github/enqueue",
    tag = "operator",
    params(crate::routes::EnqueueRequest),
    security(("bearerAuth" = [])),
    responses(
        (status = 200, description = "Whether the label is applied", body = crate::routes::EnqueueResponse),
        (status = 400, description = "Bad repo or pull number", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Not the mark-ready app, or no label for the repository", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "No such pull request", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub fn enqueue_status() {}

/// Take a pull request out of its repository's merge queue (mark-ready app only)
#[utoipa::path(
    delete,
    path = "/operator/github/enqueue",
    tag = "operator",
    params(crate::routes::EnqueueRequest),
    security(("bearerAuth" = [])),
    responses(
        (status = 200, description = "The label is off; `already` and `reason` say when it was not on", body = crate::routes::EnqueueResponse),
        (status = 400, description = "Bad repo or pull number", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Not the mark-ready app, no label for the repository, or the PR fails a guard", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "No such pull request", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 502, description = "GitHub is unreachable or errored", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub fn dequeue_pull() {}

/// Propose an intake item
#[utoipa::path(
    post,
    path = "/workspaces/{wid}/intake",
    tag = "workspaces",
    params(("wid" = Uuid, Path, description = "Workspace id")),
    request_body = CreateIntakeItem,
    security(("bearerAuth" = [])),
    responses(
        (status = 201, body = IntakeItem, description = "The proposed item"),
        (status = 400, response = BadRequest),
        (status = 403, response = Forbidden),
        (status = 404, response = NotFound),
    )
)]
pub fn create_intake_item() {}

/// List a workspace's intake items
#[utoipa::path(
    get,
    path = "/workspaces/{wid}/intake",
    tag = "workspaces",
    params(("wid" = Uuid, Path, description = "Workspace id"), ListIntakeQuery),
    security(("bearerAuth" = [])),
    responses(
        (status = 200, body = Vec<IntakeItem>, description = "Items newest first"),
        (status = 403, response = Forbidden),
        (status = 404, response = NotFound),
    )
)]
pub fn list_intake_items() {}

/// Get an intake item
#[utoipa::path(
    get,
    path = "/workspaces/{wid}/intake/{id}",
    tag = "workspaces",
    params(
        ("wid" = Uuid, Path, description = "Workspace id"),
        ("id" = Uuid, Path, description = "Intake item id")
    ),
    security(("bearerAuth" = [])),
    responses(
        (status = 200, body = IntakeItem),
        (status = 403, response = Forbidden),
        (status = 404, response = NotFound),
    )
)]
pub fn get_intake_item() {}

/// Accept or reject a proposed intake item
#[utoipa::path(
    post,
    path = "/workspaces/{wid}/intake/{id}/triage",
    tag = "workspaces",
    params(
        ("wid" = Uuid, Path, description = "Workspace id"),
        ("id" = Uuid, Path, description = "Intake item id")
    ),
    request_body = TriageIntakeItem,
    security(("bearerAuth" = [])),
    responses(
        (status = 200, body = IntakeItem, description = "The triaged item"),
        (status = 400, response = BadRequest),
        (status = 403, response = Forbidden),
        (status = 404, response = NotFound),
        (status = 409, response = Conflict),
    )
)]
pub fn triage_intake_item() {}

/// List a workspace's connections
///
/// Always three rows, GitHub, Slack and Linear, with who serves the workspace
/// on each. Never a token or a secret.
#[utoipa::path(
    get,
    path = "/workspaces/{wid}/connections",
    tag = "integrations",
    params(("wid" = Uuid, Path, description = "Workspace id")),
    security(("bearerAuth" = [])),
    responses(
        (status = 200, description = "One row per surface", body = Vec<Connection>),
        (status = 403, response = Forbidden),
    )
)]
pub fn list_connections() {}

/// Connect a workspace's own account
///
/// The token is checked with the provider before it is stored. Sending only
/// the inbound secret on a surface that already has a connection updates the
/// secret and keeps the token.
#[utoipa::path(
    put,
    path = "/workspaces/{wid}/connections/{surface}",
    tag = "integrations",
    params(
        ("wid" = Uuid, Path, description = "Workspace id"),
        ("surface" = ConnectionSurface, Path, description = "github, slack or linear"),
    ),
    request_body = SetConnection,
    security(("bearerAuth" = [])),
    responses(
        (status = 200, description = "The surface's row", body = Connection),
        (status = 400, description = "The provider refused the token, or the body does not fit the surface", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, response = Forbidden),
        (status = 404, description = "Not a surface", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 502, description = "The provider could not be asked; nothing was stored", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 503, description = "This instance has no FEDERATION_ENCRYPTION_KEY to store a connection with", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub fn set_connection() {}

/// Remove a workspace's own connection
///
/// `204` whether or not the workspace had one. The workspace is then served
/// only if the operator opened it and the server holds a credential.
#[utoipa::path(
    delete,
    path = "/workspaces/{wid}/connections/{surface}",
    tag = "integrations",
    params(
        ("wid" = Uuid, Path, description = "Workspace id"),
        ("surface" = ConnectionSurface, Path, description = "github, slack or linear"),
    ),
    security(("bearerAuth" = [])),
    responses(
        (status = 204, description = "No own connection remains"),
        (status = 403, response = Forbidden),
        (status = 404, description = "Not a surface", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub fn clear_connection() {}
