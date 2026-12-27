//! Request DTOs. Response shapes use the `maidan_types` models directly
//! since they already derive `Serialize`. The DTOs here mirror the
//! domain `New<X>` structs but exist so the HTTP boundary can evolve
//! independently of the storage layer (e.g., omitting `workspace_id` in
//! a nested route in favor of the path parameter).

use chrono::{DateTime, Utc};
use maidan_types::{
    ApiTokenId, AppId, AppInstallationId, ApprovalGate, ApprovalGateId, ApprovalRisk, ArtifactKind,
    BlockedReason, ChannelId, ChannelMemberRole, ContentBlock, DeclaredStatus, DeclineReason,
    DelegationGrantId, EgressSurface, EmailDeliveryMode, EscalationPolicy, EventKind, Footprint,
    FsmHookId, LandColor, LandGateStatus, Member, MemberFreeze, MemberId, MemberKind, PeerId,
    QueueClaimer, RecipeSpec, RefSide, RelationKind, ReviewDecision, ShareTicket, SlashCommandId,
    SlashHandlerKind, TaskAttributes, TaskEngine, TaskKind, ThreadDependency, ThreadId,
    TokenPolicy, TokenQuota, VoteKind, WaitlistEntry, WaitlistEntryId, WebhookSubscriptionId,
    Workspace, WorkspaceId,
};
use maidan_types::{ResultDelivery, ThreadResult};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

#[derive(Debug, Deserialize, ToSchema)]
pub struct CreateWorkspace {
    pub name: String,
}

/// Body for `POST /operator/workspaces`. Opens another workspace and its first
/// admin. Both fields are trimmed. Blank is a 400 after the capability check,
/// so a body of `{}` still reaches it.
#[derive(Debug, Deserialize, ToSchema)]
pub struct ProvisionWorkspace {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub admin_handle: String,
}

/// `POST /operator/workspaces` response. `token.secret` is shown once.
#[derive(Debug, Serialize, ToSchema)]
pub struct ProvisionedWorkspace {
    pub workspace: Workspace,
    pub member: Member,
    pub token: MintApiTokenResponse,
}

/// Body for `PATCH /workspaces/:id`. Sets the display name. The workspace id
/// stays. Trimmed; 1 to 200 characters.
#[derive(Debug, Deserialize, ToSchema)]
pub struct RenameWorkspace {
    /// Omitted or blank is a 400 once the caller has `workspace:write`.
    /// Defaulted so a body of `{}` still reaches the capability check.
    #[serde(default)]
    pub name: String,
}

/// Body for `PATCH /members/:id`. Sets the member's display name; a blank
/// name clears it.
/// Defaulted so a body of `{}` still reaches the capability check.
#[derive(Debug, Deserialize, ToSchema)]
pub struct SetMemberDisplayName {
    #[serde(default)]
    pub display_name: String,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct EraseWorkspace {
    pub confirm_workspace_id: uuid::Uuid,
}

/// The body of `DELETE /operator/workspaces/{id}`.
#[derive(Debug, Deserialize, ToSchema)]
pub struct OperatorEraseWorkspace {
    /// The id in the path again, so a mistyped path erases nothing.
    pub confirm_workspace_id: uuid::Uuid,
    /// Why, for the audit log.
    pub reason: String,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct CreateMember {
    pub handle: String,
    pub display_name: Option<String>,
    pub kind: MemberKind,
}

/// Body for `POST /workspaces/{wid}/agents`. There is no `kind` and no
/// capability list: the member is always an agent, and its token always holds
/// the `maidan.agent.worker` set.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateAgent {
    /// 1 to 64 characters, no whitespace. Unique in the workspace.
    pub handle: String,
    pub display_name: Option<String>,
    /// The token's label. Defaults to the handle.
    pub label: Option<String>,
    pub expires_at: Option<chrono::DateTime<chrono::Utc>>,
}

/// `POST /workspaces/{wid}/agents` response. `token.secret` is shown once.
#[derive(Debug, Serialize, ToSchema)]
pub struct CreatedAgentResponse {
    pub member: Member,
    pub token: MintApiTokenResponse,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct CreateChannel {
    pub name: String,
    pub topic: Option<String>,
    #[serde(default)]
    pub private: bool,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct AddChannelMember {
    pub member_id: uuid::Uuid,
    /// `member` (default) or `admin`.
    pub role: Option<ChannelMemberRole>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateThread {
    pub title: Option<String>,
    /// What the task is about, in the creator's words.
    pub description: Option<String>,
    pub parent_thread_id: Option<uuid::Uuid>,
    /// The task's claim footprint, stored with the thread so the claim queue
    /// never sees it without one: the producer declares it at intake under
    /// the `workspace:write` that creating the thread needs. Refining it
    /// later is `PUT /threads/{id}/footprint`.
    #[serde(default)]
    pub footprint: Option<Footprint>,
    /// The task's attributes: what kind of work it is, who or what should
    /// do it, and whether it needs a threat model. Stored with the thread;
    /// replaced later by `PUT /threads/{id}/attributes`.
    #[serde(default)]
    pub attributes: Option<TaskAttributes>,
    /// The thread's dispatch priority (higher is more urgent; the default is
    /// 0), stored with the thread under the creator's `workspace:write`.
    /// Changing it later is `PUT /threads/{id}/priority`.
    #[serde(default)]
    pub priority: Option<i64>,
    /// A thread this one replaces, such as the previous round of the same
    /// task. In the same transaction as the create, that thread is closed as
    /// `superseded` by the new one, exactly as `POST
    /// /threads/{id}/close-abandoned` with `duplicate_of` would close it: its
    /// dependents move here and the open pull requests the change flow opened
    /// for it are handed here, not
    /// withdrawn. It does not hold its ticket against the new thread, so a
    /// round can be replaced without cancelling it first. It must be an open
    /// or in-review thread of this workspace that you may close (its
    /// producer, its claim holder, or a maintainer), and needs
    /// `thread:transition`. Any refusal creates nothing.
    #[serde(default)]
    pub supersedes: Option<uuid::Uuid>,
}

/// Actions a caller may name on `POST /threads/{id}`.
/// `request_changes` is not one of them: sending work back is a review
/// decision, not a transition action. The same three values are the MCP
/// `transition_thread.action` enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum TransitionAction {
    /// `open` to `in_review`.
    StartReview,
    /// `in_review` to `closed`.
    Close,
    /// `closed` to `archived`.
    Archive,
}

/// Body of `POST /threads/{id}/close-abandoned`.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CloseAbandonedThread {
    /// `duplicate`, `abandoned`, or `superseded`.
    pub reason: maidan_types::CloseReason,
    /// The thread that covers this one: required for `duplicate`, optional
    /// for `superseded`, refused for `abandoned`. Must be a live thread you
    /// can read in the same workspace. A `superseded` thread hands its open
    /// pull requests to this one, which then answers for them: they stay
    /// open and queued, and that thread's rounds deliver to them. It must be
    /// open or in review, and not already tracking an open pull request in
    /// the same repository (409, naming it). Every other close withdraws
    /// them.
    #[serde(default)]
    pub duplicate_of: Option<uuid::Uuid>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct TransitionThread {
    /// `start_review`, `close`, or `archive`. An unknown action is a 400 at
    /// the extractor. To send work back, submit a review with decision
    /// `request_changes`.
    pub action: TransitionAction,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct AssignThread {
    pub assignee_id: uuid::Uuid,
    /// Optional handoff note for the assignee.
    #[serde(default)]
    pub note: Option<String>,
}

/// Set a thread's durable owner — the accountable party, distinct from the
/// assignee/claimer.
#[derive(Debug, Deserialize, ToSchema)]
pub struct SetThreadOwner {
    pub owner_id: uuid::Uuid,
}

/// Rename a thread. The title is required and non-empty — a rename gives the
/// thread a name, so a blank title is rejected.
#[derive(Debug, Deserialize, ToSchema)]
pub struct RenameThread {
    pub title: String,
}

/// Atomically claim an unassigned thread for a member. The claimer is both the
/// actor and the assignee.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ClaimThread {}

/// Claim the next unassigned/expired thread in a channel.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ClaimNextThread {
    /// Lease in seconds (1 s to 7 days). The holder renews before it lapses;
    /// a lapsed claim is reaped and the thread returns to the queue with a
    /// `ClaimExpired`. Omitted, the server's default lease applies
    /// (`MAIDAN_CLAIM_DEFAULT_LEASE_SECS`, 600 s).
    #[serde(default)]
    #[schema(minimum = 1, maximum = 604800)]
    pub lease_secs: Option<i64>,
    /// Only claim a thread whose footprint names this repository (`owner/name`
    /// or a GitHub clone URL), or a review whose `repo` attribute names it, for
    /// a worker whose checkout is that repository. Any other thread without a
    /// footprint is then never claimed.
    #[serde(default)]
    pub repo: Option<String>,
    /// Only claim a thread routed to this engine (`unattended`, `session` or
    /// `human`), for a worker that serves one kind of work. A thread routed
    /// to another engine, or not routed at all, is then never claimed.
    #[serde(default)]
    pub engine: Option<TaskEngine>,
    /// The service lane this worker runs in (`batch` or `flex`). Lane breaks
    /// ties, never filters: among threads of equal priority and wait, threads
    /// in this lane come first, then unlaned ones, then other lanes. Omitted,
    /// unlaned threads win the tie.
    #[serde(default)]
    pub lane: Option<maidan_types::TaskLane>,
    /// Only claim a thread of this kind (`change`, `plan` or `review`); a
    /// thread that never named its kind is a change. A review seat claims with
    /// `review` and its `repo`, and no `engine`, to take every review in that
    /// repository whatever engine wrote the change. Omitted, any kind.
    #[serde(default)]
    pub kind: Option<TaskKind>,
}

/// Extend a claimed thread's lease, for the current assignee holding the
/// matching fencing token. `claim_lease_id` is the value returned in the
/// claiming response's `Thread.claim_lease_id`; a stale holder whose claim was
/// reclaimed presents an outdated token and is rejected.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct RenewClaim {
    pub claim_lease_id: uuid::Uuid,
    /// The new lease, in seconds from now (1 s to 7 days).
    #[schema(minimum = 1, maximum = 604800)]
    pub lease_secs: i64,
}

/// Acknowledge a claim and start the working clock. The current holder presents
/// its fencing token; the working clock (`work_started_at`) is stamped once and
/// preserved on re-acknowledge.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct AcknowledgeClaim {
    pub claim_lease_id: uuid::Uuid,
}

/// Keep a transcript of what the agent did under a claim the caller holds or
/// held.
/// Remove secrets before sending it: the server refuses only the token it came
/// with and the shapes its credential guard knows.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct KeepRunRecord {
    pub claim_lease_id: uuid::Uuid,
    /// UTF-8 text, at most 1 MiB. Cut the middle out of a longer one.
    pub transcript: String,
}

/// Leave a note of where the work stands for whoever holds the task next. The
/// current holder presents its fencing token. Send the whole checkpoint each
/// time: it replaces the last one, and a field left out is empty.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CheckpointClaim {
    pub claim_lease_id: uuid::Uuid,
    /// What is finished, at most 1000 characters.
    #[serde(default)]
    #[schema(max_length = 1000)]
    pub done: Option<String>,
    /// What is still to do, at most 1000 characters.
    #[serde(default)]
    #[schema(max_length = 1000)]
    pub remaining: Option<String>,
    /// The first thing to do next, at most 1000 characters.
    #[serde(default)]
    #[schema(max_length = 1000)]
    pub next_step: Option<String>,
    /// The branch the work so far is pushed to: letters, digits, `.`, `_`, `/`
    /// and `-`.
    #[serde(default)]
    #[schema(max_length = 200)]
    pub branch: Option<String>,
    /// The last commit pushed, as a full 40- or 64-character SHA.
    #[serde(default)]
    pub head_sha: Option<String>,
}

/// Release a claim (graceful handoff): the current holder returns the thread to
/// the queue by presenting its fencing token. `decline` says why the holder
/// will not work it; there is no free text, so nothing here can carry the
/// name of an account or a credential.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ReleaseClaim {
    pub claim_lease_id: uuid::Uuid,
    /// Why you will not work this thread. `own_family` (a review of your own
    /// model family's change) and `unworkable` stop `claim-next` handing you
    /// this thread; `no_capacity` stops it handing you anything until `until`.
    /// Omit for a plain release.
    #[serde(default)]
    pub decline: Option<DeclineReason>,
    /// With `no_capacity` only: when you can work again, at most 31 days
    /// ahead. Omitted, 30 minutes. Claiming a thread directly ends it early.
    #[serde(default)]
    pub until: Option<DateTime<Utc>>,
}

/// Release every live claim the calling member holds in the workspace, for a
/// claimant that restarted. `note` lands on each release's assignment event.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ReleaseOwnClaims {
    #[serde(default)]
    pub note: Option<String>,
}

/// Add a task-dependency edge — the thread in the path depends on
/// `depends_on_thread_id`.
#[derive(Debug, Deserialize, ToSchema)]
pub struct AddThreadDependency {
    pub depends_on_thread_id: uuid::Uuid,
}

/// Create a task schedule. When due, the sweeper creates a thread titled
/// `title` in `channel_id`. `interval_secs` omitted (or null) = one-shot; a
/// positive value = recurring. `first_run_at` omitted = fire on the next tick
/// (defaults to now).
#[derive(Debug, Deserialize, ToSchema)]
pub struct CreateTaskSchedule {
    pub channel_id: uuid::Uuid,
    pub title: String,
    #[serde(default)]
    pub interval_secs: Option<i64>,
    #[serde(default)]
    pub first_run_at: Option<chrono::DateTime<chrono::Utc>>,
    /// When set, each firing instantiates this recipe (parent + DAG children)
    /// instead of creating one bare thread.
    #[serde(default)]
    pub recipe_id: Option<uuid::Uuid>,
}

/// Create a recipe blueprint. `spec` is the `RecipeSpec` (params, definition of
/// done, retry, inline DAG children).
#[derive(Debug, Deserialize, ToSchema)]
pub struct CreateRecipe {
    pub channel_id: uuid::Uuid,
    pub name: String,
    pub spec: RecipeSpec,
}

/// Instantiate a recipe: `params` are validated against the recipe's declared
/// params (required ones must be present).
#[derive(Debug, Deserialize, ToSchema)]
pub struct InstantiateRecipe {
    #[serde(default)]
    #[schema(value_type = Object)]
    pub params: serde_json::Value,
}

/// Create (or rotate) a named secret. The `value` is encrypted at rest and
/// never returned by `list` — only by `resolve`.
#[derive(Debug, Deserialize, ToSchema)]
pub struct CreateSecret {
    pub name: String,
    pub value: String,
}

/// Trust a host with the workspace's secret values: a lowercase hostname or
/// IPv4 address, with no scheme, port or path.
#[derive(Debug, Deserialize, ToSchema)]
pub struct AllowSecretEgressHost {
    pub host: String,
}

/// Create a memory block. `label` is the block's within-workspace key; `value`
/// defaults to empty, `read_only` to false. Creating an existing label returns
/// the existing block (concurrent-safe).
#[derive(Debug, Deserialize, ToSchema)]
pub struct CreateMemoryBlock {
    pub label: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub char_limit: Option<i64>,
    #[serde(default)]
    pub read_only: bool,
    #[serde(default)]
    pub value: Option<String>,
}

/// Full-rewrite a memory block's value at the revision the writer read. A
/// block another write has moved past that revision is refused (409): read it
/// again, redo the change and write back. A read-only block or a value over the
/// block's char limit is rejected (400).
#[derive(Debug, Deserialize, ToSchema)]
pub struct SetMemoryBlockValue {
    pub value: String,
    /// The block's `revision` when this writer read it.
    pub expected_revision: i64,
}

/// Set a thread's review requirement: `required_count` distinct qualifying
/// approvals before it can `close`. `max_rounds` is how many send-backs one
/// cycle allows before a person decides. Omit it to leave the cap as it is.
#[derive(Debug, Deserialize, ToSchema)]
pub struct SetReviewRequirement {
    pub required_count: i64,
    #[serde(default)]
    pub max_rounds: Option<i64>,
}

/// Name a reviewer for a thread — the eligible set (empty = open review).
#[derive(Debug, Deserialize, ToSchema)]
pub struct AddReviewer {
    pub member_id: uuid::Uuid,
}

/// Submit a review decision. The reviewer is the caller; an owner/assignee may
/// submit but it won't count toward the requirement.
#[derive(Debug, Deserialize, ToSchema)]
pub struct SubmitReview {
    pub decision: ReviewDecision,
    #[serde(default)]
    pub note: Option<String>,
    /// The `evidence_root` of the review packet being decided on
    /// (`GET /threads/{id}/review-packet`). Required to approve.
    #[serde(default)]
    pub evidence_root: Option<String>,
    /// The full commit SHA of the change head you reviewed. When given and
    /// the change's tracked head has moved, the verdict is refused with 409.
    #[serde(default)]
    pub head_sha: Option<String>,
}

/// Record a LandGate pointer. `land` is optional — a fail is always red; a pass
/// defaults to green; amber is flags-then-still-engages and is not a land.
#[derive(Debug, Deserialize, ToSchema)]
pub struct SetLandGate {
    pub status: LandGateStatus,
    #[serde(default)]
    pub artifact_sha: Option<String>,
    #[serde(default)]
    pub land: Option<LandColor>,
}

/// The body of `PUT /workspaces/{id}/land-gate/advisor`.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct SetLandGateAdvisor {
    /// The workspace's own API key for the provider. Stored encrypted, never
    /// returned.
    pub api_key: String,
    /// Whose key it is. Absent, TypeSafe's.
    #[serde(default)]
    pub provider: Option<crate::land_gate_advisor::AdvisorProvider>,
    /// For Cloudflare only, and required there: the id of the account whose
    /// Workers AI the token calls. `api_key` is then that account's token.
    #[serde(default)]
    pub account_id: Option<String>,
}

/// The query of `DELETE /workspaces/{id}/land-gate/advisor`.
#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
#[serde(deny_unknown_fields)]
pub struct ClearLandGateAdvisor {
    /// Whose key to forget. Absent, TypeSafe's.
    #[serde(default)]
    pub provider: Option<crate::land_gate_advisor::AdvisorProvider>,
}

impl std::fmt::Debug for SetLandGateAdvisor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SetLandGateAdvisor")
            .field("api_key", &"<redacted>")
            .field("provider", &self.provider)
            .field(
                "account_id",
                &self.account_id.as_ref().map(|_| "<redacted>"),
            )
            .finish()
    }
}

/// A resolved secret value — the `resolve` response body. This is the only
/// place a secret value crosses the wire out of Maidan.
#[derive(Debug, Serialize, ToSchema)]
pub struct SecretValue {
    pub name: String,
    pub value: String,
}

/// Freeze a member — the kill-switch. `reason` is an optional audit note.
#[derive(Debug, Deserialize, ToSchema)]
pub struct FreezeMember {
    #[serde(default)]
    pub reason: Option<String>,
}

/// The result of freezing a member: the freeze record + the number of active
/// claims released (leases dropped).
#[derive(Debug, Serialize, ToSchema)]
pub struct FreezeResult {
    pub freeze: MemberFreeze,
    pub released: u64,
}

/// Pause (`false`) or resume (`true`) a schedule.
#[derive(Debug, Deserialize, ToSchema)]
pub struct SetTaskScheduleActive {
    pub active: bool,
}

/// Add a skill — to a member (`declares`) or a thread (`requires`).
#[derive(Debug, Deserialize, ToSchema)]
pub struct AddSkill {
    pub skill: String,
}

/// Define (or redefine) a glossary term. The term itself is the path segment;
/// this is the body. `aliases` defaults to empty when omitted.
#[derive(Debug, Deserialize, ToSchema)]
pub struct SetGlossaryTerm {
    pub definition: String,
    #[serde(default)]
    pub aliases: Option<Vec<String>>,
}

/// Set a task's structured result. `result` is arbitrary JSON.
/// `claim_lease_id` is the caller's live claim on the thread (the claim
/// response's `thread.claim_lease_id`); a lease that lapsed and was taken
/// over, or was released, is refused 409 `claim-lost` and nothing is stored.
#[derive(Debug, Deserialize, ToSchema)]
pub struct SetThreadResult {
    #[schema(value_type = Object)]
    pub result: serde_json::Value,
    #[schema(value_type = String, format = Uuid)]
    pub claim_lease_id: uuid::Uuid,
}

/// Set a thread's persisted steer — durable steering guidance.
#[derive(Debug, Deserialize, ToSchema)]
pub struct SetThreadSteer {
    pub steer: String,
}

/// Home a producer's `run_id` on a thread as `parent_run_id`. The value is the
/// producer's string — Maidan does not mint a parallel id.
#[derive(Debug, Deserialize, ToSchema)]
pub struct SetThreadLineage {
    pub parent_run_id: String,
}

/// Query params for the live-claims list.
#[derive(Debug, Deserialize, ToSchema, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ActiveClaimsQuery {
    /// `owner/name` (or a GitHub clone URL); omitted lists every repository.
    pub repo: Option<String>,
}

/// Query params for finding a workspace's threads by task attribute. The
/// attribute filters themselves arrive as `attr.<field>` parameters (see
/// the route's OpenAPI entry); `engine`, `tier` and `lane` are accepted
/// bare as shorthand for `attr.engine`, `attr.tier` and `attr.lane`.
#[derive(Debug, Deserialize, ToSchema, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct FindThreadsQuery {
    /// Max threads to return (default 100, clamped 1..=500).
    pub limit: Option<i64>,
    /// Exclusive keyset cursor: the prior page's last thread id.
    pub cursor: Option<uuid::Uuid>,
    /// `"oldest"` (default) or `"newest"`: the direction of the keyset walk.
    pub order: Option<String>,
    /// Only threads routed to this engine (`unattended`, `session` or `human`).
    pub engine: Option<String>,
    /// Only threads carrying this review tier (`A` or `B`).
    pub tier: Option<String>,
    /// Only threads in this service lane (`batch` or `flex`).
    pub lane: Option<String>,
}

/// Query params for a workspace's queue depth: the filters
/// `POST /workspaces/:wid/threads/claim-next` takes, so the depth sizes a pool
/// of workers that claim with them.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct WorkspaceQueueDepthQuery {
    /// Count only threads whose footprint names this repository (`owner/name`
    /// or a GitHub clone URL), or reviews whose `repo` attribute names it.
    /// Omitted, any work.
    pub repo: Option<String>,
    /// Count only threads routed to this engine (`unattended`, `session` or
    /// `human`). Omitted, any work.
    pub engine: Option<TaskEngine>,
    /// Count only threads of this kind (`change`, `plan` or `review`); a
    /// thread that never named its kind is a change. Omitted, any kind.
    pub kind: Option<TaskKind>,
    /// `me`: count only the threads claim-next would hand the caller, leaving
    /// out reviews of its own model family's changes, threads it declined as
    /// its own family's, threads needing a skill it lacks, and every thread
    /// while it is frozen. Omitted, every thread the filters admit.
    pub claimable_by: Option<QueueClaimer>,
}

/// Query params for a thread's transition history.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ThreadTransitionsQuery {
    /// Maximum rows to return, oldest first (default 100, at most 500).
    pub limit: Option<i64>,
}

/// Query params for removing a slot's capacity.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct SlotQuery {
    /// The slot's name.
    pub slot: String,
}

/// Query params for the swarm ramp metrics.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct SwarmMetricsQuery {
    /// `owner/name` (or a GitHub clone URL); omitted, every repository.
    pub repo: Option<String>,
    /// Only pull requests opened at or after this time (RFC 3339).
    pub since: Option<chrono::DateTime<chrono::Utc>>,
    /// Only pull requests opened before this time (RFC 3339): with `since`,
    /// one time window.
    pub until: Option<chrono::DateTime<chrono::Utc>>,
    /// Rounds after which an unmerged task is flagged non-converging (default 3).
    pub rounds_limit: Option<i64>,
    /// Commits behind at which a round's base is flagged stale (default 50).
    pub behind_limit: Option<i64>,
    /// Only tasks routed to this engine (`unattended`, `session` or `human`).
    pub engine: Option<TaskEngine>,
    /// Only tasks of this kind (`change`, `plan` or `review`); a task never
    /// described counts as a change.
    pub kind: Option<maidan_types::TaskKind>,
    /// Only tasks of this size (`S`, `M` or `L`).
    pub size: Option<maidan_types::TaskSize>,
    /// Only tasks whose spend was mostly with this model provider, as the
    /// usage reports named it (`anthropic`, `openai`, `xai`, ...).
    pub provider: Option<String>,
    /// Only tasks mostly run by this harness (`claude-code`, `cursor`,
    /// `codex`, ...).
    pub harness: Option<String>,
    /// Only tasks for these Linear issues, comma-separated
    /// (`ENG-5843,ENG-5824`): the task's `linear_issue` attribute, else the
    /// one its change result named. Rollups count only these tasks.
    pub linear_issue: Option<String>,
}

/// Query params for finding a thread from an external reference: a Slack
/// channel (with a message `ts`), or a repository and pull request number.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ThreadLookupQuery {
    /// A Slack channel id (`C0123ABCD`). Alone, the thread the channel is
    /// linked to.
    pub slack_channel: Option<String>,
    /// A Slack message `ts`: the thread whose result was posted as that
    /// message or into that Slack thread.
    pub slack_ts: Option<String>,
    /// `owner/name` (or a GitHub clone URL), with `pr_number`.
    pub repo: Option<String>,
    /// The pull request (or issue) number in `repo`.
    pub pr_number: Option<i64>,
}

/// Body of `POST /workspaces/{id}/credits/top-ups`.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct TopUpRequest {
    /// Whole dollars to add, 1 to 10000.
    #[schema(minimum = 1, maximum = 10000, example = 5)]
    pub usd: i64,
    /// How it is paid: `usdc` (the default), a transfer on Base from any
    /// wallet; or `card`, a hosted checkout for a person, which is the next
    /// rail and answers 409 until an instance configures it.
    #[serde(default)]
    pub method: maidan_types::TopUpMethod,
}

/// Body of `POST /operator/workspaces/{id}/credits/grants`.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CreditGrantRequest {
    /// USD micros to add, at most 10,000 dollars.
    #[schema(minimum = 1, maximum = 10000000000_i64, example = 5000000)]
    pub usd_micros: i64,
    /// Why, kept on the ledger row: the transaction hash of an unmatched
    /// deposit, or the reason for a courtesy credit.
    #[schema(example = "unmatched deposit 0x54e2…:7")]
    pub note: String,
}

/// Query params for the operator's unmatched deposits.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct UnmatchedDepositsQuery {
    /// At most this many, newest first (default 100, at most 1000).
    pub limit: Option<i64>,
}

/// Query params for a month of usage.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct UsageMonthQuery {
    /// `YYYY-MM` (UTC); omitted, the current month.
    pub month: Option<String>,
}

/// Query params for a fleet conformance check: the published harness profile
/// to check against, each field optional (an unset or blank one is not
/// checked), and how many of the newest completed reports to read.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct FleetConformanceQuery {
    pub harness: Option<String>,
    pub harness_version: Option<String>,
    pub provider: Option<String>,
    pub model: Option<String>,
    /// sha256, hex, of the boot pack every call must list.
    pub boot_pack_sha256: Option<String>,
    /// Newest completed reports to read, 1 to 1000; omitted, 200.
    pub limit: Option<i64>,
}

/// Query params for model and effort by task class.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct UsageRoutingQuery {
    /// Completed tasks a model and effort needs in a class before it can be
    /// suggested, 1 to 1000; omitted, 3.
    pub min_completed: Option<i64>,
}

/// Query params for per-seat cost from the usage ledger.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct SeatCostParams {
    /// Inclusive window start (RFC 3339); omitted, the first report.
    pub since: Option<DateTime<Utc>>,
    /// Exclusive window end (RFC 3339); omitted, now.
    pub until: Option<DateTime<Utc>>,
    /// Most seats to list, 1 to 1000; omitted, 100.
    pub limit: Option<i64>,
}

/// Query params for rework by model, effort and kind of task.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ReworkParams {
    /// Inclusive start of the reviews read (RFC 3339); omitted, the first.
    pub since: Option<DateTime<Utc>>,
    /// Exclusive end (RFC 3339); omitted, now.
    pub until: Option<DateTime<Utc>>,
}

/// Query params for lifting a repository pause.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct RepoPauseQuery {
    /// `owner/name` (or a GitHub clone URL).
    pub repo: String,
}

/// Query params for workspace run-lineage reads.
#[derive(Debug, Deserialize, ToSchema, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct RunLineageQuery {
    /// The producer `run_id` (e.g. The waiter envelope). Empty / missing /
    /// whitespace is 400 after capability check. Not a minted Maidan id.
    #[serde(default)]
    pub parent_run_id: String,
}

/// Open a durable human-approval gate: the REST twin of MCP
/// `request_approval`. The gate is attributed to the caller; the body cannot
/// name a requester. Unknown fields are refused: a misspelled `thread_id`
/// would otherwise open an unattached gate that holds nobody.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct RequestApprovalGate {
    /// What needs approval, in words a person can decide on.
    pub prompt: String,
    /// Optional JSON Schema for structured detail the person may supply with
    /// their decision. Kept on the gate.
    #[serde(default)]
    #[schema(value_type = Option<Object>)]
    pub schema: Option<serde_json::Value>,
    /// Optional thread to hold: while the gate is pending, `claim_next` does
    /// not hand the thread to an agent. The caller must be able to read it
    /// (403 otherwise; 404 for an unknown thread).
    #[serde(default)]
    pub thread_id: Option<ThreadId>,
    /// How much a wrong accept would cost; `high` when omitted. The
    /// workspace's approval policy reads it for a model's accept.
    #[serde(default)]
    pub risk: ApprovalRisk,
}

/// Answer a human-approval gate: accept / decline / cancel, with the HMAC
/// `request_state` the server issued alongside the pending gate.
#[derive(Debug, Deserialize, ToSchema)]
pub struct AnswerApprovalGate {
    /// The opaque integrity token from the pending-gate list — must verify.
    pub request_state: String,
    /// `accept`, `decline`, or `cancel`. Any other value is a bad request — an
    /// empty or unknown action is never a silent accept.
    pub action: String,
    /// Optional structured detail the human supplies with their decision.
    #[serde(default)]
    #[schema(value_type = Option<Object>)]
    pub content: Option<serde_json::Value>,
}

/// A pending approval gate plus the `request_state` a human echoes back to
/// answer it.
#[derive(Debug, Serialize, ToSchema)]
pub struct ApprovalGateView {
    pub gate: ApprovalGate,
    pub request_state: String,
    /// A model's live request, through `approval_decide`, for a person to
    /// confirm accepting this gate. Absent when no model is waiting on one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_request: Option<ModelRequestView>,
}

/// Who a model asked through, and whose confirmation it is waiting for. The
/// link itself is never listed: only the person it was issued to has it.
#[derive(Debug, Serialize, ToSchema)]
pub struct ModelRequestView {
    /// The member whose credential the model used, the one who can confirm.
    pub member_id: MemberId,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_version: Option<String>,
    /// The credential client's id, when `client_source` is `credential`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
    /// Where `client_name` came from: the credential, the client's own
    /// `clientInfo` (self-reported), or nowhere.
    pub client_source: maidan_types::ClientIdentitySource,
    pub expires_at: DateTime<Utc>,
}

/// Body for `POST /auth/approval-confirmations/confirm`: the gate and the
/// token from a confirmation link's fragment.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ConfirmApprovalGate {
    pub gate_id: ApprovalGateId,
    pub token: String,
}

/// Body for `PUT /workspaces/:id/approval-policy`. It replaces the whole
/// policy: a field left out or `null` is back on its default, and with both
/// left out the workspace has no policy of its own.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct SetApprovalPolicy {
    /// The lowest gate risk at which a model's accept through
    /// `approval_decide` needs a person's confirmation. Default `low`.
    #[serde(default)]
    pub confirm_at: Option<ApprovalRisk>,
    /// How long a confirmation link lives, in seconds: 60 to 3600. Default
    /// 600. A link already sent keeps the lifetime it was minted with.
    #[serde(default)]
    #[schema(minimum = 60, maximum = 3600)]
    pub confirm_link_ttl_seconds: Option<i64>,
}

/// A task's dependency edges plus whether it is ready to run.
#[derive(Debug, Serialize, ToSchema)]
pub struct ThreadDependenciesView {
    pub dependencies: Vec<ThreadDependency>,
    /// True when every dependency is terminal (closed/archived) — the task is
    /// ready to claim.
    pub ready: bool,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct UnassignThread {}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateMessage {
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub metadata: serde_json::Value,
    /// Typed structured content. When present and `body` is empty, the server
    /// derives `body` from these blocks for search/back-compat.
    #[serde(default)]
    pub content: Option<Vec<ContentBlock>>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct EditMessageRequest {
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub metadata: Option<serde_json::Value>,
    /// Replacement structured content. Omitted → keep existing.
    #[serde(default)]
    pub content: Option<Vec<ContentBlock>>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct CreateMention {
    pub member_id: uuid::Uuid,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateVote {
    /// `approve`, `request_changes`, or `ack`. Any other kind is a 400.
    pub kind: VoteKind,
    /// Optional confidence weight, by convention in `0..=1`, for weighted
    /// consensus. Omit to state no confidence.
    #[serde(default)]
    pub confidence: Option<f64>,
}

/// Seed a new work thread from a source message — the write side of "re-ask".
/// `inclusion`: `pointer` (default, lineage edge only) or `quote` (the seed's
/// first message quotes the source). `channel_id` defaults to the source's
/// channel. The seed is a titled, claimable child; the source is untouched;
/// lineage is a `seeded_from` reference edge (new thread → source message).
#[derive(Debug, Deserialize, ToSchema)]
pub struct SeedFromMessage {
    pub title: String,
    #[serde(default)]
    pub inclusion: Option<String>,
    #[serde(default)]
    pub channel_id: Option<uuid::Uuid>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateReaction {
    pub emoji: String,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct RemoveReaction {
    pub emoji: String,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct RetractVote {
    pub kind: VoteKind,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PinMessage {
    pub message_id: uuid::Uuid,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct CreateReference {
    pub src_kind: RefSide,
    pub src_id: uuid::Uuid,
    pub dst_kind: RefSide,
    pub dst_id: uuid::Uuid,
    /// Typed relation. Snake_case string; controlled set
    /// `RelationKind::CONTROLLED`, unknown values round-trip via `Other`.
    #[schema(value_type = String)]
    pub relation: RelationKind,
}

#[derive(Debug, Deserialize, ToSchema, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ThreadContextQuery {
    #[serde(default = "default_limit")]
    pub message_limit: i64,
    #[serde(default = "default_transition_limit")]
    pub transition_limit: i64,
    pub message_cursor: Option<uuid::Uuid>,
    /// Include full `body_before`/`body_after` on each edit (heavy). Default
    /// `false` returns edit metadata only — the largest token lever on a pack.
    #[serde(default)]
    pub include_edits: bool,
    /// Include the workspace glossary (canonical term definitions) so the pack is
    /// grounded in shared vocabulary. Default `true`; omitted from the response
    /// when the glossary is empty. Set `false` to drop it for a token-tight pack.
    #[serde(default = "default_true")]
    pub include_glossary: bool,
    /// As-of context replay: reconstruct the thread as it stood at this
    /// event-log id, deterministic over the immutable log. Omit for the live
    /// pack. An unknown id is `404`.
    pub as_of: Option<i64>,
    /// Token budget for the message page. When set, a page over budget is
    /// folded — the opening message and the recent tail are kept, the middle is
    /// elided into an auditable `elision` marker on the response. Omit to cap
    /// by rows only.
    pub token_budget: Option<i64>,
    /// Attach parent grounding to a child thread's pack: the parent's opening
    /// ask + latest decision, orienting a fresh claimer. Default `true`; absent
    /// for root threads and withheld for a cross-channel or DM parent. Set
    /// `false` for the leanest possible pack.
    #[serde(default = "default_true")]
    pub include_parent_grounding: bool,
    /// Attach in-channel accepted/closed decisions so a fresh claimer sees what
    /// the channel already decided. Default `true`; omitted when empty. Waiter
    /// envelopes (`maidan.waiter.result/1`) appear only when `status` is
    /// `reviewed`. `result_kind` is a namespaced string, not a closed enum. Set
    /// `false` for the leanest pack. Withheld on DM channels.
    #[serde(default = "default_true")]
    pub include_accepted_decisions: bool,
    /// Stop eliding once the canonical pack is at most this many bytes.
    /// Elision grows by fixed blocks. Omit for no cap.
    pub max_bytes: Option<i64>,
    /// Return the prefix and the tail as two JSON strings, the same strings
    /// MCP puts in its two content parts, with the prefix sha256 and length.
    #[serde(default)]
    pub split: bool,
    /// A delta since `message_cursor` or `since_prefix_sha`, instead of the
    /// whole pack. `since_prefix_sha` requests this on its own.
    #[serde(default)]
    pub delta: bool,
    /// When this equals the current prefix sha256, the delta is only the tail.
    pub since_prefix_sha: Option<String>,
}

/// Query for `GET /threads/:id/tool-transcript`.
#[derive(Debug, Deserialize, ToSchema, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ToolTranscriptQuery {
    /// Max messages to scan (default 200, clamped 1..=500).
    pub limit: Option<i64>,
}

/// Body for `PUT /workspaces/:wid/wip-limit`. `limit: null` clears the cap
/// (unlimited); a value caps concurrent live claims per member (`0` freezes
/// claiming).
#[derive(Debug, Deserialize, ToSchema)]
pub struct SetWipLimit {
    pub limit: Option<i64>,
}

/// Body for `PUT /workspaces/:wid/delegation-policy`. `max_grant_days` is the
/// longest a delegation grant may live (1–3650); `null` restores the default,
/// 90 days.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct SetDelegationPolicy {
    pub max_grant_days: Option<i64>,
}

/// Body for `POST /threads/:id/cancel`: why the task is being cancelled, 1 to
/// 500 characters after trimming. It is posted on the thread and kept as the
/// dispatch park's reason.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CancelThread {
    pub reason: String,
}

/// Body for `PUT /threads/:id/unclaimable` — park a thread from dispatch with a
/// reason (must be non-empty).
#[derive(Debug, Deserialize, ToSchema)]
pub struct MarkUnclaimable {
    pub reason: String,
}

/// Body for `PUT /threads/:id/block` — set an explicit dispatch block. `reason`
/// is the closed `BlockedReason` enum
/// (`dag|gate|human|child|quota|unclaimable`); unknown → 400 at the extractor.
#[derive(Debug, Deserialize, ToSchema)]
pub struct SetThreadBlock {
    pub reason: BlockedReason,
    /// Human-readable note explaining why the thread is blocked.
    #[serde(default)]
    pub note: Option<String>,
}

/// Body for `PUT /threads/:id/status` — declare the agent's self-reported
/// status. `status` is the closed `DeclaredStatus` enum
/// (`working|needs_input|needs_review|blocked|done`); `stalled` is refused.
/// `note` is a one-sentence description.
#[derive(Debug, Deserialize, ToSchema)]
pub struct DeclareStatusRequest {
    pub status: DeclaredStatus,
    pub note: String,
    /// With `needs_input`: why now, the ways to answer, links and any draft.
    /// The note is the question.
    #[serde(default)]
    pub question: Option<maidan_types::QuestionAsk>,
    /// With any other status: the question whose answer the caller has read.
    #[serde(default)]
    pub answer_received: Option<maidan_types::QuestionId>,
}

/// Body for `POST /threads/:id/question/answer`: an option, the person's own
/// words, or both.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct AnswerQuestionRequest {
    /// The question the person was shown.
    pub question_id: maidan_types::QuestionId,
    /// Its place in the question's `options`, from 0.
    #[serde(default)]
    pub option: Option<u8>,
    #[serde(default)]
    pub text: Option<String>,
}

/// Body for `PUT /threads/:id/wait` — set a wait timer. On `wait_until` the
/// sweeper escalates via `on_timeout` (default `notify`); an optional `reason`
/// records why the thread is waiting.
#[derive(Debug, Deserialize, ToSchema)]
pub struct SetThreadWait {
    pub wait_until: chrono::DateTime<chrono::Utc>,
    #[serde(default)]
    pub on_timeout: Option<EscalationPolicy>,
    #[serde(default)]
    pub reason: Option<String>,
}

/// Body for `PUT /threads/:id/priority` — set a thread's dispatch priority.
/// Higher = more urgent; the default is 0.
#[derive(Debug, Deserialize, ToSchema)]
pub struct SetThreadPriority {
    pub priority: i64,
}

/// Body for `POST /workspaces/:id/legal-holds` — place a legal hold. `reason` is
/// required (non-empty).
#[derive(Debug, Deserialize, ToSchema)]
pub struct PlaceLegalHold {
    pub reason: String,
}

/// The workspace's WIP limit; `null` when unset (unlimited).
#[derive(Debug, Serialize, ToSchema)]
pub struct WipLimitView {
    pub limit: Option<i64>,
}

/// A member's WIP status: current live-claim count + the workspace limit
/// (`null` = unlimited).
#[derive(Debug, Serialize, ToSchema)]
pub struct MemberWipView {
    pub live_claims: i64,
    pub limit: Option<i64>,
}

/// Body for `PUT /workspaces/:id/spawn-budget` — the workspace's cap on agent
/// fan-out. A full replace: an omitted or `null` axis is unlimited, so `{}`
/// clears the budget. `0` freezes an axis.
#[derive(Debug, Deserialize, ToSchema)]
pub struct SetSpawnBudget {
    /// Max direct child threads per parent.
    #[serde(default)]
    pub max_children: Option<i64>,
    /// Max thread nesting depth (a root thread is depth 1).
    #[serde(default)]
    pub max_depth: Option<i64>,
    /// Max tool calls recorded on one thread.
    #[serde(default)]
    pub max_tools: Option<i64>,
}

/// The workspace's spawn budget; a `null` axis is unlimited.
#[derive(Debug, Serialize, ToSchema)]
pub struct SpawnBudgetView {
    pub max_children: Option<i64>,
    pub max_depth: Option<i64>,
    pub max_tools: Option<i64>,
}

/// Query for a channel's agent-work DLQ.
#[derive(Debug, Deserialize, ToSchema, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct DlqQuery {
    /// Max entries to return (default 50, clamped 1..=200).
    pub limit: Option<i64>,
}

fn default_transition_limit() -> i64 {
    50
}

#[derive(Debug, Deserialize, ToSchema, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct WorkspaceContextQuery {
    #[serde(default = "default_workspace_thread_limit")]
    pub thread_limit: i64,
    #[serde(default)]
    pub message_limit: i64,
    #[serde(default)]
    pub transition_limit: i64,
    pub thread_cursor: Option<uuid::Uuid>,
    /// Include full edit bodies on every nested thread pack (heavy). Default
    /// `false` returns edit metadata only.
    #[serde(default)]
    pub include_edits: bool,
    /// Include the workspace glossary once at the top level (grounding). Default
    /// `true`; omitted when empty. Set `false` to drop it.
    #[serde(default = "default_true")]
    pub include_glossary: bool,
    /// Token budget applied to **each** nested thread's message page. Omit for
    /// row-only caps.
    pub token_budget: Option<i64>,
    /// Byte cap applied to each nested thread pack.
    pub max_bytes: Option<i64>,
}

fn default_workspace_thread_limit() -> i64 {
    10
}

#[derive(Debug, Deserialize, ToSchema, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListMessagesQuery {
    #[serde(default = "default_limit")]
    pub limit: i64,
}

/// Query for `GET /channels/:cid/threads` — keyset pagination over a channel's
/// live threads, `(created_at, id)` ascending. `limit` defaults to 100 (clamped
/// 1..=500); `cursor` is the prior page's last thread id (exclusive).
/// `order=newest` reverses the walk (the cursor then continues it newest
/// first). `since` keeps threads created at or after the RFC 3339 instant;
/// `result_kind` keeps threads whose stored result carries that kind;
/// `status` keeps threads whose declared status is the named one. Filters
/// apply before the limit.
#[derive(Debug, Deserialize, ToSchema, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListThreadsQuery {
    pub limit: Option<i64>,
    pub cursor: Option<uuid::Uuid>,
    pub order: Option<String>,
    pub since: Option<chrono::DateTime<chrono::Utc>>,
    pub result_kind: Option<String>,
    pub status: Option<String>,
}

/// Query for `GET /workspaces/:id/land-gate/advice`: ids ascend, so the last
/// id of a page is the next page's `after`. `limit` is clamped 1..=500.
#[derive(Debug, Deserialize, ToSchema, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct LandGateAdviceQuery {
    #[serde(default)]
    pub after: i64,
    #[serde(default = "default_limit")]
    pub limit: i64,
}

#[derive(Debug, Deserialize, ToSchema, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListMessageEditsQuery {
    #[serde(default = "default_limit")]
    pub limit: i64,
}

fn default_limit() -> i64 {
    100
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Deserialize, ToSchema, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListReferencesQuery {
    /// List references FROM this source (forward edges). Give either the
    /// `src_*` pair OR the `dst_*` pair.
    pub src_kind: Option<RefSide>,
    pub src_id: Option<uuid::Uuid>,
    /// List references TO this target (reverse edges — "what references this").
    pub dst_kind: Option<RefSide>,
    pub dst_id: Option<uuid::Uuid>,
    /// Optional relation filter (a `RelationKind` wire string, e.g. `refutes`).
    #[schema(value_type = Option<String>)]
    pub relation: Option<RelationKind>,
}

#[derive(Debug, Deserialize, ToSchema, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListEventsQuery {
    #[serde(default)]
    pub after_id: i64,
    #[serde(default = "default_limit")]
    pub limit: i64,
    /// Projector shape: restrict to one channel.
    #[serde(default)]
    pub channel_id: Option<uuid::Uuid>,
    /// Projector shape: restrict to one thread.
    #[serde(default)]
    pub thread_id: Option<uuid::Uuid>,
    /// Comma-separated event kinds (`message_posted,thread_ready`). Empty/absent = all.
    /// Unknown tokens fail loud (400), never silently dropped.
    #[serde(default)]
    pub types: Option<String>,
    /// Durable delivery-cursor key. Floors `after_id` to the stored watermark;
    /// a too-old watermark is 409 `must_refetch`, not a clamp.
    #[serde(default)]
    pub consumer_id: Option<String>,
    /// `asc` (default) pages forward from `after_id`; `desc` returns the newest
    /// events first and pages back with `before_id`.
    #[serde(default)]
    pub order: Option<EventOrder>,
    /// With `order=desc`: only events with an id below this one, the last id of
    /// the previous page. Absent reads from the newest event.
    #[serde(default)]
    pub before_id: Option<i64>,
}

/// Which way a workspace event list runs. A screen showing recent activity
/// wants the newest page in one read, not a walk forward from the first event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum EventOrder {
    #[default]
    Asc,
    Desc,
}

#[derive(Debug, Deserialize, ToSchema, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct LogSnapshotQuery {
    /// Include the domain graph. Requires `token:admin` (or a federation
    /// peer). Default false — header and `graph_hash` only.
    #[serde(default)]
    pub include_graph: bool,
}

#[derive(Debug, Deserialize, ToSchema, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct CatchUpQuery {
    /// Exclusive cursor: events have `id > after_lsn`.
    #[serde(default)]
    pub after_lsn: i64,
    #[serde(default = "default_limit")]
    pub limit: i64,
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListAuditQuery {
    #[serde(default = "default_limit")]
    pub limit: i64,
}

#[derive(Debug, Clone, Copy, Default, Deserialize, PartialEq, Eq, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SearchMode {
    #[default]
    Lexical,
    /// Embed `q` with the configured provider and rank by cosine similarity.
    Semantic,
    /// Run lexical + semantic and fuse their normalized `[0,1]` scores
    /// (`hybrid_weight` controls the semantic share).
    Hybrid,
}

#[derive(Debug, Deserialize, ToSchema, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct SearchQuery {
    pub q: String,
    #[serde(default)]
    pub mode: SearchMode,
    #[serde(default = "default_search_limit")]
    pub limit: i64,
    /// Restrict hits to messages by this member.
    pub author: Option<uuid::Uuid>,
    /// Restrict hits to messages in threads under this channel.
    pub channel: Option<uuid::Uuid>,
    /// Restrict hits to messages whose author has this kind (`human` / `agent`).
    pub kind: Option<MemberKind>,
    /// Date-range facet: only messages posted at/after this RFC 3339 instant
    /// (inclusive lower bound).
    pub after: Option<chrono::DateTime<chrono::Utc>>,
    /// Date-range facet: only messages posted strictly before this RFC 3339
    /// instant (exclusive upper bound — a half-open window).
    pub before: Option<chrono::DateTime<chrono::Utc>>,
    /// Semantic only: query this model's embedding table (default: active provider).
    pub embedding_model: Option<String>,
    /// Hybrid only: semantic weight in `[0,1]` (default `0.5`). `combined =
    /// w*semantic + (1-w)*lexical` over the normalized scores.
    pub hybrid_weight: Option<f64>,
    /// Drop the full message `body` from each hit, returning only the bounded
    /// `snippet` (semantic hits get a truncated body prefix as their snippet).
    /// Default `false` keeps today's full-body response.
    #[serde(default)]
    pub snippet_only: bool,
}

fn default_search_limit() -> i64 {
    25
}

#[derive(Debug, Deserialize, ToSchema, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListMentionsQuery {
    #[serde(default = "default_limit")]
    pub limit: i64,
}

#[derive(Debug, Deserialize, ToSchema, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListInboxQuery {
    #[serde(default = "default_limit")]
    pub limit: i64,
}

#[derive(Debug, Deserialize, ToSchema, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListNotificationsQuery {
    /// When true, only unread notifications are returned.
    #[serde(default)]
    pub unread_only: bool,
    #[serde(default = "default_limit")]
    pub limit: i64,
}

/// The unread-notification badge count for a member.
#[derive(Debug, Serialize, ToSchema)]
pub struct UnreadCount {
    pub count: i64,
}

/// Snooze a notification until this RFC 3339 instant.
#[derive(Debug, Deserialize, ToSchema)]
pub struct SnoozeNotification {
    pub until: chrono::DateTime<chrono::Utc>,
}

/// Query for a member's buried decisions.
#[derive(Debug, Deserialize, ToSchema, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct DecisionsQuery {
    /// Only decisions produced after this RFC 3339 instant (default: 7 days ago).
    pub since: Option<chrono::DateTime<chrono::Utc>>,
    /// Max decisions to return (default 50, clamp 1..=200).
    pub limit: Option<i64>,
}

/// Query for a member's notification-backed manager digest.
#[derive(Debug, Deserialize, ToSchema, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ManagerDigestQuery {
    /// Only unread lifecycle notifications created after this instant
    /// (default: 7 days ago).
    pub since: Option<chrono::DateTime<chrono::Utc>>,
}

/// Query params for `GET /workspaces/:id/tombstones`.
#[derive(Debug, Deserialize, ToSchema, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListTombstonesQuery {
    pub channel_id: Option<uuid::Uuid>,
    pub thread_id: Option<uuid::Uuid>,
    /// Include hard-purged reconstructions from `MessageTombstoned` events.
    #[serde(default)]
    pub include_purged: bool,
    /// Max rows (default 100, clamp 1..=500).
    pub limit: Option<i64>,
}

/// Query params for `GET /workspaces/:id/kind-census`.
#[derive(Debug, Deserialize, ToSchema, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct KindCensusQuery {
    pub channel_id: Option<uuid::Uuid>,
    pub thread_id: Option<uuid::Uuid>,
}

/// Query params for `GET /workspaces/:id/results`.
#[derive(Debug, Deserialize, ToSchema, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListThreadResultsQuery {
    /// Exact-match facet on the namespaced `result_kind` string (e.g.
    /// `example.review.result/1`). Absent = every non-tombstoned result in the
    /// workspace. Not a closed enum.
    pub result_kind: Option<String>,
    /// Max results to return (default 50, clamp 1..=500).
    pub limit: Option<i64>,
}

/// Query params for `GET /workspaces/:wid/result-deliveries`.
#[derive(Debug, Deserialize, ToSchema, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListResultDeliveriesQuery {
    /// Only rows in this status: `pending`, `delivered`, `failed` or
    /// `skipped`. Absent = every status.
    pub status: Option<String>,
    /// Max rows to return (default 50, clamp 1..=200).
    pub limit: Option<i64>,
}

/// Query params for workspace import.
#[derive(Debug, Deserialize, ToSchema, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ImportQuery {
    /// `new` (default) remaps every id to a fresh one and lands the content as a
    /// brand-new workspace; `restore` preserves the bundle's ids verbatim.
    #[serde(default)]
    pub mode: ImportMode,
    /// For `restore` only: overwrite an existing workspace with the same id by
    /// erasing it first. Ignored in `new` mode. A no-op if nothing exists.
    #[serde(default)]
    pub force: bool,
}

/// Import mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema, Default)]
#[serde(rename_all = "snake_case")]
pub enum ImportMode {
    /// Remap all ids; land as a new workspace.
    #[default]
    New,
    /// Preserve ids; restore into the same identities.
    Restore,
}

/// Result of a workspace import: the id of the workspace that now holds the
/// content (a fresh id in `new` mode, the bundle's id in `restore`).
#[derive(Debug, Serialize, ToSchema)]
pub struct ImportResult {
    pub workspace_id: uuid::Uuid,
    pub mode: ImportMode,
}

/// Outcome of `POST /workspaces/export/verify`. The inner graph is not
/// imported.
#[derive(Debug, Serialize, ToSchema)]
pub struct VerifyExportResult {
    pub ok: bool,
    pub token_policy: TokenPolicy,
    pub public_key: String,
    pub content_sha256: String,
    pub workspace_id: Option<uuid::Uuid>,
}

/// `GET /operator/export-public-key` — out-of-band pin for a destination
/// instance's `MAIDAN_EXPORT_VERIFY_KEYS`.
#[derive(Debug, Serialize, ToSchema)]
pub struct ExportPublicKey {
    pub alg: String,
    pub public_key: String,
    pub token_policy: TokenPolicy,
}

/// Result of marking all of a member's notifications read.
#[derive(Debug, Serialize, ToSchema)]
pub struct MarkAllRead {
    pub cleared: i64,
}

/// Set a member's mute preference for one event kind.
#[derive(Debug, Deserialize, ToSchema)]
pub struct SetNotificationPref {
    pub kind: EventKind,
    pub muted: bool,
}

/// Follow a channel.
#[derive(Debug, Deserialize, ToSchema)]
pub struct FollowChannel {
    pub channel_id: ChannelId,
}

/// Follow a thread.
#[derive(Debug, Deserialize, ToSchema)]
pub struct FollowThread {
    pub thread_id: ThreadId,
}

/// Follow another member's work occupancy.
#[derive(Debug, Deserialize, ToSchema)]
pub struct FollowMember {
    pub followed_member_id: MemberId,
}

/// Set a member's delivery email address.
#[derive(Debug, Deserialize, ToSchema)]
pub struct SetEmail {
    pub email: String,
}

/// Query for `GET /members/:id/waiting` — the SLA in seconds an item may wait
/// before it is flagged overdue (default 86400 = 24h).
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct WaitingQuery {
    #[serde(default)]
    pub sla_secs: Option<i64>,
}

/// The keys of a browser `PushSubscription` — base64url.
#[derive(Debug, Deserialize, ToSchema)]
pub struct PushKeys {
    pub p256dh: String,
    pub auth: String,
}

/// Body for `POST /members/:id/push-subscriptions` — the browser's
/// `PushSubscription.toJSON()` shape.
#[derive(Debug, Deserialize, ToSchema)]
pub struct RegisterPushSubscription {
    pub endpoint: String,
    pub keys: PushKeys,
}

/// `GET /web-push/vapid-public-key`. `public_key` is set only when VAPID is
/// configured. `reason` is `vapid_unset` when `MAIDAN_VAPID_*` is absent.
#[derive(Debug, Serialize, ToSchema)]
pub struct VapidPublicKey {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub public_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Set a member's email delivery mode. An unknown `mode` fails deserialization
/// → `400`.
#[derive(Debug, Deserialize, ToSchema)]
pub struct SetDeliveryMode {
    pub mode: EmailDeliveryMode,
}

/// Body for `PUT /members/:id/slack-account`: the member ID from the person's
/// Slack profile.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct LinkSlackAccount {
    pub slack_user_id: String,
}

/// A member's current email delivery mode.
#[derive(Debug, Serialize, ToSchema)]
pub struct DeliveryModeView {
    pub mode: EmailDeliveryMode,
}

/// The caller's own identity: who this token/session acts as, in which
/// workspace, with what capabilities. `is_bearer` distinguishes a bearer token
/// from a session. `known_capabilities` is the full capability vocabulary,
/// so a client can render what the caller *cannot* do (vocabulary − granted) —
/// the capability card. A declared "allowed-tools" list is not a
/// grant; this is the real set.
#[derive(Debug, Serialize, ToSchema)]
pub struct WhoAmI {
    pub actor_id: uuid::Uuid,
    pub member_id: uuid::Uuid,
    pub delegation_grant_id: Option<uuid::Uuid>,
    pub workspace_id: uuid::Uuid,
    /// What this credential can do. A bearer, and a session made from a
    /// token, is that grant. An OIDC browser session is what the console
    /// can do with it: posting, editing, uploading and moving a task, as
    /// well as reading, unless a viewer invite keeps it to the read routes.
    pub capabilities: Vec<String>,
    pub is_bearer: bool,
    /// The bearer token this request used, null on a session: the id a client
    /// passes to `POST /tokens/{id}/rotate` to rotate its own secret.
    pub token_id: Option<uuid::Uuid>,
    pub known_capabilities: Vec<String>,
    /// Named sets whose full expansion the caller currently holds.
    pub capability_sets: Vec<String>,
}

/// Link a Slack channel to a Maidan thread. The link's channel and workspace
/// are derived from the thread; relayed messages are attributed to the
/// authenticated member.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct LinkSlackChannel {
    pub slack_channel_id: String,
    pub thread_id: uuid::Uuid,
}

/// Bless an external destination for egress. `selector` must be an **id**: a
/// Slack channel id (`C…`/`G…`), or a GitHub repository `owner/name` — not a
/// `#channel-name`, and not `owner/name#123`. A name is mutable, so an
/// allowlist keyed on one is not an allowlist; and on GitHub the operator
/// blesses the repository, since per-issue blessing would mean a ticket per PR.
#[derive(Debug, Deserialize, ToSchema)]
pub struct AllowEgressTarget {
    pub surface: EgressSurface,
    pub selector: String,
}

/// Who serves a workspace on a surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionSource {
    /// The workspace stored its own connection.
    Workspace,
    /// The workspace stored none, and the server's own credential serves it
    /// because its operator opened it.
    Instance,
}

/// Where a surface's deliveries to this workspace arrive, and whether the
/// secret that verifies them is stored. Never the secret.
#[derive(Debug, Serialize, ToSchema)]
pub struct ConnectionInbound {
    pub url: String,
    pub secret_set: bool,
}

/// One surface's connection, as `GET /workspaces/{wid}/connections` lists it.
/// Never a token or a secret.
#[derive(Debug, Serialize, ToSchema)]
pub struct Connection {
    pub surface: maidan_types::ConnectionSurface,
    /// Whether this server can keep a token for the workspace. `false` when
    /// the server has no `FEDERATION_ENCRYPTION_KEY`, and then a `PUT` is
    /// answered `503`.
    pub can_store: bool,
    /// `null` when nothing serves the workspace on this surface.
    pub source: Option<ConnectionSource>,
    /// The account the stored token belongs to.
    pub account: Option<String>,
    pub connected_at: Option<DateTime<Utc>>,
    /// `null` for Linear, which sends nothing in.
    pub inbound: Option<ConnectionInbound>,
}

/// The body of `PUT /workspaces/{wid}/connections/{surface}`. A `token` is
/// checked with the provider before it is stored. Sending only the inbound
/// secret on a surface that already has a connection updates the secret and
/// keeps the token.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct SetConnection {
    /// GitHub: a fine-grained personal access token. Slack: a bot token
    /// (`xoxb-...`). Linear: an API key.
    #[serde(default)]
    pub token: Option<String>,
    /// GitHub only: 16 to 128 characters with no whitespace. Verifies
    /// `X-Hub-Signature-256` on the workspace's webhook.
    #[serde(default)]
    pub webhook_secret: Option<String>,
    /// Slack only: 16 to 128 characters with no whitespace. Verifies the
    /// request signature on the workspace's events URL.
    #[serde(default)]
    pub signing_secret: Option<String>,
}

impl std::fmt::Debug for SetConnection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SetConnection")
            .field("token", &self.token.as_ref().map(|_| "<redacted>"))
            .field(
                "webhook_secret",
                &self.webhook_secret.as_ref().map(|_| "<redacted>"),
            )
            .field(
                "signing_secret",
                &self.signing_secret.as_ref().map(|_| "<redacted>"),
            )
            .finish()
    }
}

/// Link a GitHub issue/PR to a Maidan thread. `repo` is the `owner/name` full
/// name; `channel_id`/`workspace_id` are derived from the thread.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct LinkGithubIssue {
    pub repo: String,
    pub issue_number: i64,
    pub thread_id: uuid::Uuid,
}

/// Query for `DELETE /workspaces/:wid/github-links` — `repo` carries a slash
/// (`owner/name`), so the target is a query pair rather than a path. Both
/// fields are required by the handler; they are `Option` only so a request that
/// omits them fails the capability check (403) rather than query extraction
/// (400).
#[derive(Debug, Deserialize, ToSchema, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct UnlinkGithubQuery {
    pub repo: Option<String>,
    pub issue_number: Option<i64>,
}

#[derive(Debug, Deserialize, ToSchema, IntoParams)]
#[into_params(parameter_in = Query)]
#[serde(deny_unknown_fields)]
pub struct UploadArtifactQuery {
    pub kind: ArtifactKind,
    pub mime_type: Option<String>,
    /// Display name. A path keeps only its last segment; control and
    /// bidirectional-control characters are refused.
    pub filename: Option<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct MultipartUploadResponse {
    pub upload_id: String,
    pub object_key: String,
}

#[derive(Debug, Deserialize, ToSchema, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct MultipartUploadQuery {
    pub object_key: String,
}

#[derive(Debug, Deserialize, ToSchema, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct AbortMultipartQuery {
    pub upload_id: String,
    pub object_key: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct MultipartPartResponse {
    pub part_number: i32,
    pub etag: String,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct MultipartPartInput {
    pub part_number: i32,
    pub etag: String,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CompleteMultipartArtifact {
    pub object_key: String,
    pub parts: Vec<MultipartPartInput>,
    pub kind: ArtifactKind,
    pub mime_type: Option<String>,
    /// Display name; see `UploadArtifactQuery::filename`.
    pub filename: Option<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct MintWebhookResponse {
    pub webhook: WebhookResponse,
    pub secret: String,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct CreateSlashCommand {
    pub name: String,
    pub description: Option<String>,
    pub handler_kind: String,
    pub handler_target: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct SlashCommandResponse {
    pub id: SlashCommandId,
    pub workspace_id: WorkspaceId,
    pub name: String,
    pub description: Option<String>,
    pub handler_kind: SlashHandlerKind,
    pub handler_target: String,
    pub enabled: bool,
    pub created_at: DateTime<Utc>,
    pub revoked_at: Option<DateTime<Utc>>,
}

impl From<maidan_types::SlashCommand> for SlashCommandResponse {
    fn from(c: maidan_types::SlashCommand) -> Self {
        Self {
            id: c.id,
            workspace_id: c.workspace_id,
            name: c.name,
            description: c.description,
            handler_kind: c.handler_kind,
            handler_target: c.handler_target,
            enabled: c.enabled,
            created_at: c.created_at,
            revoked_at: c.revoked_at,
        }
    }
}

#[derive(Debug, Serialize, ToSchema)]
pub struct MintSlashCommandResponse {
    pub command: SlashCommandResponse,
    pub secret: Option<String>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct CreateFsmHook {
    pub label: Option<String>,
    pub from_state: Option<String>,
    pub to_state: Option<String>,
    pub handler_kind: String,
    pub handler_target: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct FsmHookResponse {
    pub id: FsmHookId,
    pub workspace_id: WorkspaceId,
    pub label: Option<String>,
    pub from_state: Option<String>,
    pub to_state: Option<String>,
    pub handler_kind: SlashHandlerKind,
    pub handler_target: String,
    pub enabled: bool,
    pub created_at: DateTime<Utc>,
    pub revoked_at: Option<DateTime<Utc>>,
}

impl From<maidan_types::FsmHook> for FsmHookResponse {
    fn from(h: maidan_types::FsmHook) -> Self {
        Self {
            id: h.id,
            workspace_id: h.workspace_id,
            label: h.label,
            from_state: h.from_state.map(|s| s.as_str().to_string()),
            to_state: h.to_state.map(|s| s.as_str().to_string()),
            handler_kind: h.handler_kind,
            handler_target: h.handler_target,
            enabled: h.enabled,
            created_at: h.created_at,
            revoked_at: h.revoked_at,
        }
    }
}

#[derive(Debug, Serialize, ToSchema)]
pub struct MintFsmHookResponse {
    pub hook: FsmHookResponse,
    pub secret: Option<String>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct CreateWebhook {
    pub url: String,
    pub label: Option<String>,
    pub event_kinds: Vec<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct WebhookResponse {
    pub id: WebhookSubscriptionId,
    pub workspace_id: WorkspaceId,
    pub url: String,
    pub label: Option<String>,
    pub event_kinds: Vec<String>,
    pub enabled: bool,
    pub created_at: DateTime<Utc>,
    pub revoked_at: Option<DateTime<Utc>>,
    // The token the webhook acts as and whether it still can. Present only
    // on a list read by a caller who may list the workspace's tokens
    // (`token:admin`); absent for every other caller and on a create.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub acts_as: Option<WebhookActsAs>,
}

// Where a webhook's token stands. A webhook is revoked at its next event
// once its token is `ended`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum WebhookTokenStatus {
    // The token can register the webhook again and has no expiry.
    Live,
    // The token can register the webhook again and ends at `expires_at`.
    Expiring,
    // The token no longer can: revoked, expired, rotated, its member
    // deactivated, its capability gone, or the webhook has no token.
    Ended,
}

// The token a webhook acts as, never its secret. `token_id` is absent when
// the webhook was registered without a token, which never delivers;
// `expires_at` is when the token expires or expired, if it has an expiry.
#[derive(Debug, Serialize, ToSchema)]
pub struct WebhookActsAs {
    pub token_id: Option<ApiTokenId>,
    pub label: Option<String>,
    pub status: WebhookTokenStatus,
    pub expires_at: Option<DateTime<Utc>>,
}

impl From<maidan_types::WebhookSubscription> for WebhookResponse {
    fn from(w: maidan_types::WebhookSubscription) -> Self {
        Self {
            id: w.id,
            workspace_id: w.workspace_id,
            url: w.url,
            label: w.label,
            event_kinds: w.event_kinds,
            enabled: w.enabled,
            created_at: w.created_at,
            revoked_at: w.revoked_at,
            acts_as: None,
        }
    }
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct RegisterApp {
    pub slug: String,
    pub name: String,
    pub description: Option<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct AppResponse {
    pub id: AppId,
    pub workspace_id: WorkspaceId,
    pub slug: String,
    pub name: String,
    pub description: Option<String>,
    pub created_by: MemberId,
    pub created_at: DateTime<Utc>,
}

impl From<maidan_types::App> for AppResponse {
    fn from(a: maidan_types::App) -> Self {
        Self {
            id: a.id,
            workspace_id: a.workspace_id,
            slug: a.slug,
            name: a.name,
            description: a.description,
            created_by: a.created_by,
            created_at: a.created_at,
        }
    }
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct InstallApp {
    #[serde(default)]
    pub granted_capabilities: Vec<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct AppInstallationResponse {
    pub id: AppInstallationId,
    pub app_id: AppId,
    pub workspace_id: WorkspaceId,
    pub bot_member_id: MemberId,
    pub granted_capabilities: Vec<String>,
    pub installed_at: DateTime<Utc>,
    pub revoked_at: Option<DateTime<Utc>>,
}

impl From<maidan_types::AppInstallation> for AppInstallationResponse {
    fn from(i: maidan_types::AppInstallation) -> Self {
        Self {
            id: i.id,
            app_id: i.app_id,
            workspace_id: i.workspace_id,
            bot_member_id: i.bot_member_id,
            granted_capabilities: i.granted_capabilities,
            installed_at: i.installed_at,
            revoked_at: i.revoked_at,
        }
    }
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct MintAppToken {
    pub label: Option<String>,
    #[serde(default)]
    pub capabilities: Vec<String>,
    pub expires_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub quotas: Vec<TokenQuota>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct MintAppTokenResponse {
    pub id: ApiTokenId,
    pub secret: String,
    pub workspace_id: WorkspaceId,
    pub app_installation_id: AppInstallationId,
    pub bot_member_id: MemberId,
    pub capabilities: Vec<String>,
    pub expires_at: Option<DateTime<Utc>>,
    pub quotas: Vec<TokenQuota>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct MintApiToken {
    pub label: Option<String>,
    #[serde(default)]
    pub capabilities: Vec<String>,
    /// Named set (`maidan.agent.worker` / `maidan.human.admin`). Combined
    /// with `capabilities` this is progressive grant: requested ⊆ set.
    #[serde(default)]
    pub capability_set: Option<String>,
    pub expires_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub quotas: Vec<TokenQuota>,
}

/// Holder-side attenuation body. No `token:admin` — the caller can only drop
/// rights they already hold.
#[derive(Debug, Deserialize, ToSchema)]
pub struct AttenuateToken {
    pub capabilities: Vec<String>,
    pub expires_at: Option<DateTime<Utc>>,
    pub label: Option<String>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct DelegateToken {
    pub grant_id: uuid::Uuid,
    /// Optional further attenuation. Empty uses the intersection of the
    /// grant and the delegate's current authority.
    #[serde(default)]
    pub capabilities: Vec<String>,
    pub expires_at: Option<DateTime<Utc>>,
    pub label: Option<String>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateDelegationGrant {
    pub subject_id: uuid::Uuid,
    pub delegate_id: uuid::Uuid,
    pub capabilities: Vec<String>,
    pub purpose: String,
    pub expires_at: DateTime<Utc>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct CapabilitySetView {
    pub name: String,
    pub capabilities: Vec<String>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct SetWorkspaceHandle {
    pub handle: String,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct CreatePeer {
    pub name: String,
    pub base_url: String,
    /// Workspace on the remote peer to poll; defaults to the path workspace when omitted.
    pub remote_workspace_id: Option<uuid::Uuid>,
    /// The bearer this instance presents when it polls the remote, and accepts
    /// when the remote pushes here: one the remote issued for this instance (its
    /// own peer secret for us, or an API token reading `remote_workspace_id`).
    /// 32 to 512 characters, no whitespace. Omitted, one is generated and
    /// returned, and the remote has to be given it.
    #[serde(default)]
    pub secret: Option<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct PeerResponse {
    pub id: PeerId,
    pub workspace_id: WorkspaceId,
    pub remote_workspace_id: WorkspaceId,
    pub name: String,
    pub base_url: String,
    pub enabled: bool,
    pub last_synced_event_id: i64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl From<maidan_types::Peer> for PeerResponse {
    fn from(p: maidan_types::Peer) -> Self {
        Self {
            id: p.id,
            workspace_id: p.workspace_id,
            remote_workspace_id: p.remote_workspace_id,
            name: p.name,
            base_url: p.base_url,
            enabled: p.enabled,
            last_synced_event_id: p.last_synced_event_id,
            created_at: p.created_at,
            updated_at: p.updated_at,
        }
    }
}

#[derive(Debug, Serialize, ToSchema)]
pub struct MintPeerResponse {
    pub peer: PeerResponse,
    pub secret: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ApiTokenSummary {
    pub id: ApiTokenId,
    pub workspace_id: WorkspaceId,
    pub member_id: MemberId,
    pub label: Option<String>,
    pub capabilities: Vec<String>,
    pub created_at: DateTime<Utc>,
    pub expires_at: Option<DateTime<Utc>>,
    pub revoked_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct SetMentionWebhook {
    pub webhook_id: Option<uuid::Uuid>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct MentionWebhookConfig {
    pub webhook_id: Option<WebhookSubscriptionId>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct MintApiTokenResponse {
    pub id: ApiTokenId,
    pub secret: String,
    pub workspace_id: WorkspaceId,
    pub member_id: MemberId,
    pub capabilities: Vec<String>,
    pub expires_at: Option<DateTime<Utc>>,
    pub quotas: Vec<TokenQuota>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct DelegateTokenResponse {
    pub grant_id: DelegationGrantId,
    pub delegate_id: MemberId,
    pub token: MintApiTokenResponse,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateShareTicket {
    pub channel_id: uuid::Uuid,
    pub expires_at: DateTime<Utc>,
    #[serde(default)]
    pub artifact_shas: Vec<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ShareTicketResponse {
    pub ticket: ShareTicket,
    pub artifact_shas: Vec<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct MintShareTicketResponse {
    pub ticket: ShareTicket,
    pub artifact_shas: Vec<String>,
    /// Returned once. Only its SHA-256 hash is persisted.
    pub secret: String,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateWorkspaceInvite {
    /// The address the invite is bound to. The identity that accepts it must
    /// present this email, verified by the identity provider.
    pub email: String,
    /// `viewer` or `member`. Never above the inviter's own role.
    pub role: maidan_types::WorkspaceInviteRole,
    /// Defaults to seven days from now; at most thirty.
    #[serde(default)]
    pub expires_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct MintWorkspaceInviteResponse {
    pub invite: maidan_types::WorkspaceInvite,
    /// Returned once. Only its SHA-256 hash is persisted.
    pub secret: String,
    /// The path to send the invitee: sign in (or up) with the identity
    /// provider and join this workspace. Shown once, like `secret`.
    pub accept_path: String,
}

#[derive(Debug, Deserialize, ToSchema, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct OidcLoginQuery {
    /// The workspace to sign in to. Leave it out for the front door: the
    /// callback signs in to the identity's most recently used workspace. An id
    /// is not looked up before the redirect, so an unknown one redirects like a
    /// real one and is refused at the callback.
    pub workspace_id: Option<uuid::Uuid>,
    pub return_to: Option<String>,
    /// A workspace invite secret (`maid_inv_…`). The callback joins the
    /// identity to the invite's workspace when its verified email matches.
    /// Takes the place of `workspace_id`.
    pub invite: Option<String>,
}

#[derive(Debug, Deserialize, ToSchema, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct OidcCallbackQuery {
    pub state: String,
    pub code: Option<String>,
    pub mock_sub: Option<String>,
    pub mock_email: Option<String>,
}

#[derive(Debug, Clone, Deserialize, ToSchema, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct OidcSignupQuery {
    /// The invite token from the operator's invite link, or a workspace
    /// invite secret (`maid_inv_…`), which joins an existing workspace
    /// instead of creating one. Optional: an address in the instance's
    /// sign-up domain list needs none.
    pub invite: Option<String>,
    pub return_to: Option<String>,
    /// Display name for the workspace this sign-up creates. Omitted or
    /// blank, the workspace is named after the new member. Longer than 200
    /// characters, or containing a control character, the start is refused.
    /// Ignored when `invite` joins an existing workspace.
    pub workspace_name: Option<String>,
}

/// The console's sign-up start after its Turnstile check, as a form POST.
/// The token rides in the body rather than the URL, so it stays out of
/// proxy and access logs and the browser's history (#1632).
#[derive(Debug, Deserialize, ToSchema)]
pub struct OidcSignupForm {
    pub invite: Option<String>,
    pub return_to: Option<String>,
    /// Display name for the new workspace. Omitted or blank, it is named
    /// after the new member. Longer than 200 characters, or containing a
    /// control character, the start is refused.
    pub workspace_name: Option<String>,
    /// The Turnstile widget's token.
    pub turnstile: Option<String>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct JoinWaitlistRequest {
    pub email: String,
    /// What the visitor would use Maidan for, in their own words.
    pub use_case: String,
    /// The visitor agreed to be contacted about a place. A join without
    /// consent is refused: the consent timestamp is the point of the row.
    pub consent: bool,
    /// Left empty by people. The page hides this field; a form-filling bot
    /// fills it, and its join is answered like any other and not stored.
    #[serde(default)]
    pub website: Option<String>,
    /// The Turnstile widget's token. Required when the instance runs
    /// Turnstile, ignored otherwise.
    #[serde(default)]
    pub turnstile_token: Option<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct WaitlistEntryView {
    pub id: WaitlistEntryId,
    pub email: String,
    pub use_case: String,
    pub consented_at: chrono::DateTime<chrono::Utc>,
    pub status: String,
    pub invite_expires_at: Option<chrono::DateTime<chrono::Utc>>,
    pub workspace_id: Option<WorkspaceId>,
    pub created_at: chrono::DateTime<chrono::Utc>,
}

impl From<WaitlistEntry> for WaitlistEntryView {
    fn from(entry: WaitlistEntry) -> Self {
        Self {
            id: entry.id,
            email: entry.email,
            use_case: entry.use_case,
            consented_at: entry.consented_at,
            status: entry.status.as_str().to_string(),
            invite_expires_at: entry.invite_expires_at,
            workspace_id: entry.workspace_id,
            created_at: entry.created_at,
        }
    }
}

#[derive(Debug, Serialize, ToSchema)]
pub struct InviteMintedView {
    pub entry: WaitlistEntryView,
    /// The invite token, shown exactly once. Only its hash is stored.
    pub invite_token: String,
    /// Where the invite link points, on this instance's origin.
    pub signup_path: String,
    pub invite_expires_at: chrono::DateTime<chrono::Utc>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct SessionResponse {
    pub member_id: MemberId,
    pub workspace_id: WorkspaceId,
    pub expires_at: DateTime<Utc>,
    /// The token a session made by `POST /auth/session/from-token` holds the
    /// authority of; `null` for an OIDC session.
    pub token_id: Option<ApiTokenId>,
    /// Display name of the signed-in member, when one is set. `null` when the
    /// member has none. The id stays in `member_id`.
    pub display_name: Option<String>,
}

/// One workspace the signed-in person can switch to.
#[derive(Debug, Serialize, ToSchema)]
pub struct SessionWorkspace {
    pub workspace_id: WorkspaceId,
    /// The workspace's display name (a label, not an address).
    pub name: String,
    /// The person's member in that workspace.
    pub member_id: MemberId,
    pub handle: String,
    /// `true` for the workspace this session is in.
    pub current: bool,
}

/// `GET /auth/session/workspaces`: the session's own workspace first, then
/// every other workspace the identity it signed in with is a member of,
/// newest sign-in first, at most 200.
#[derive(Debug, Serialize, ToSchema)]
pub struct SessionWorkspaces {
    pub workspaces: Vec<SessionWorkspace>,
}

/// Propose an intake item: incoming work that is not a task yet. `source`
/// defaults from the caller: an app installation is `integration`, an agent
/// member is `agent`, anyone else is `human`.
#[derive(Debug, Deserialize, ToSchema)]
pub struct CreateIntakeItem {
    pub title: String,
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub source: Option<maidan_types::IntakeSource>,
}

/// Filter and page a workspace's intake items, newest first.
#[derive(Debug, Deserialize, ToSchema, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListIntakeQuery {
    /// Only items in this state.
    pub state: Option<maidan_types::IntakeState>,
    /// Max items to return (default 50, clamped 1..=200).
    pub limit: Option<i64>,
    /// Exclusive keyset cursor: the prior page's last item id.
    pub cursor: Option<uuid::Uuid>,
}

/// The two triage outcomes.
#[derive(Debug, Clone, Copy, Deserialize, ToSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum IntakeTriageDecision {
    Accept,
    Reject,
}

/// Triage a proposed intake item once. `accept` links `thread_id` (an
/// existing thread in the workspace) or creates a thread in `channel_id`
/// from the item's title and body; give exactly one. `reject` needs a
/// non-empty `reason`.
#[derive(Debug, Deserialize, ToSchema)]
pub struct TriageIntakeItem {
    pub decision: IntakeTriageDecision,
    #[serde(default)]
    pub thread_id: Option<uuid::Uuid>,
    #[serde(default)]
    pub channel_id: Option<uuid::Uuid>,
    #[serde(default)]
    pub reason: Option<String>,
}

/// One message's votes inside `GET /threads/{tid}/votes`: a count per kind,
/// then every vote row (who voted, which kind, when, optional confidence).
#[derive(Debug, Serialize, ToSchema)]
pub struct MessageVotes {
    #[schema(value_type = uuid::Uuid)]
    pub message_id: maidan_types::MessageId,
    pub approve: u32,
    pub request_changes: u32,
    pub ack: u32,
    pub votes: Vec<maidan_types::Vote>,
}

/// `GET /threads/{tid}/votes`: the votes on a thread's messages in one read.
/// Only messages that hold at least one vote appear, oldest message first.
#[derive(Debug, Serialize, ToSchema)]
pub struct ThreadVotes {
    #[schema(value_type = uuid::Uuid)]
    pub thread_id: ThreadId,
    pub messages: Vec<MessageVotes>,
}

impl MessageVotes {
    pub fn tally(message_id: maidan_types::MessageId, votes: Vec<maidan_types::Vote>) -> Self {
        let count = |k: VoteKind| {
            u32::try_from(votes.iter().filter(|v| v.kind == k).count()).unwrap_or(u32::MAX)
        };
        Self {
            message_id,
            approve: count(VoteKind::Approve),
            request_changes: count(VoteKind::RequestChanges),
            ack: count(VoteKind::Ack),
            votes,
        }
    }
}

/// A thread's stored result and where it went (#1719): `GET /threads/{id}/result`.
/// The result fields are the stored [`ThreadResult`]; `delivery_state` and
/// `deliveries` say whether it reached its `deliver_to` targets, so a claimant
/// sees a result that is stored but not delivered without a second request.
#[derive(Debug, Serialize, ToSchema)]
pub struct ThreadResultView {
    pub thread_id: ThreadId,
    #[schema(value_type = Object)]
    pub result: serde_json::Value,
    pub produced_by: MemberId,
    pub produced_at: DateTime<Utc>,
    /// One word for every target together: `failed` when any target failed,
    /// else `pending` when any is still armed, else `delivered` when any
    /// arrived, else `skipped` when every target was refused, and
    /// `not_routable` when the result names no target at all.
    pub delivery_state: String,
    /// Each target's row, as `GET /threads/{id}/deliveries` lists them.
    pub deliveries: Vec<ResultDelivery>,
}

impl ThreadResultView {
    pub fn new(result: ThreadResult, deliveries: Vec<ResultDelivery>) -> Self {
        Self {
            thread_id: result.thread_id,
            result: result.result,
            produced_by: result.produced_by,
            produced_at: result.produced_at,
            delivery_state: delivery_state(&deliveries).to_string(),
            deliveries,
        }
    }
}

/// The roll-up [`ThreadResultView::delivery_state`] documents.
pub fn delivery_state(deliveries: &[ResultDelivery]) -> &'static str {
    use maidan_types::status;
    let any = |s: &str| deliveries.iter().any(|d| d.status == s);
    if deliveries.is_empty() {
        "not_routable"
    } else if any(status::FAILED) {
        "failed"
    } else if any(status::PENDING) {
        "pending"
    } else if any(status::DELIVERED) {
        "delivered"
    } else {
        "skipped"
    }
}
