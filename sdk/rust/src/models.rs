//! Response models, from the server's OpenAPI schemas.
//!
//! Every model keeps the members it does not declare (added to the server after
//! this crate was published) in `extra`, so a new field never fails a response;
//! [`Workspace::unknown_members`] and its twins list them. Timestamps are RFC
//! 3339 strings. A string enum carries an `Other` variant for a value this crate
//! does not know, so a new state or kind decodes too.

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value};

/// Collects the paths of members a model did not declare, recursively.
trait Members {
    fn unknown(&self, _path: &str, _out: &mut Vec<String>) {}
}

impl Members for String {}
impl Members for bool {}
impl Members for i64 {}
impl Members for u64 {}
impl Members for Value {}

impl<T: Members> Members for Option<T> {
    fn unknown(&self, path: &str, out: &mut Vec<String>) {
        if let Some(v) = self {
            v.unknown(path, out);
        }
    }
}

impl<T: Members> Members for Vec<T> {
    fn unknown(&self, path: &str, out: &mut Vec<String>) {
        for (i, v) in self.iter().enumerate() {
            v.unknown(&format!("{path}[{i}]"), out);
        }
    }
}

macro_rules! open_enum {
    ($(#[$meta:meta])* $name:ident { $($(#[$vmeta:meta])* $variant:ident => $wire:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq, Eq, Hash)]
        pub enum $name {
            $($(#[$vmeta])* $variant,)+
            /// A value this crate does not know yet.
            Other(String),
        }

        impl $name {
            /// The wire form.
            pub fn as_str(&self) -> &str {
                match self {
                    $(Self::$variant => $wire,)+
                    Self::Other(s) => s,
                }
            }
        }

        impl From<&str> for $name {
            fn from(s: &str) -> Self {
                match s {
                    $($wire => Self::$variant,)+
                    other => Self::Other(other.to_string()),
                }
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.as_str())
            }
        }

        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
                s.serialize_str(self.as_str())
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
                Ok(String::deserialize(d)?.as_str().into())
            }
        }

        impl Members for $name {}
    };
}

macro_rules! model {
    ($(#[$meta:meta])* $name:ident { $($(#[$fmeta:meta])* $field:ident : $ty:ty),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
        #[non_exhaustive]
        pub struct $name {
            $($(#[$fmeta])* pub $field: $ty,)+
            /// Members the server sent that this model does not declare.
            #[serde(flatten)]
            pub extra: Map<String, Value>,
        }

        impl $name {
            /// Paths of every member, here or nested, that the server sent and
            /// this crate does not model. Empty when the models match the server.
            pub fn unknown_members(&self) -> Vec<String> {
                let mut out = Vec::new();
                Members::unknown(self, stringify!($name), &mut out);
                out
            }
        }

        impl Members for $name {
            fn unknown(&self, path: &str, out: &mut Vec<String>) {
                out.extend(self.extra.keys().map(|k| format!("{path}.{k}")));
                $(Members::unknown(&self.$field, &format!("{path}.{}", stringify!($field)), out);)+
            }
        }
    };
}

open_enum! {
    /// A thread's FSM state.
    ThreadState { Open => "open", InReview => "in_review", Closed => "closed", Archived => "archived" }
}

open_enum! {
    /// Whether a member is a person or an agent.
    MemberKind { Human => "human", Agent => "agent" }
}

open_enum! {
    /// What an uploaded artifact is.
    ArtifactKind {
        Screenshot => "screenshot",
        Recording => "recording",
        Transcript => "transcript",
        CodeDump => "code_dump",
        Attachment => "attachment",
        ContextSnapshot => "context_snapshot",
    }
}

open_enum! {
    /// How an import treats ids: `New` remaps them, `Restore` keeps them.
    ImportMode { New => "new", Restore => "restore" }
}

open_enum! {
    /// One end of a [`Reference`].
    RefSide { Thread => "thread", Message => "message" }
}

open_enum! {
    /// A reviewer's verdict.
    ReviewDecision { Approve => "approve", RequestChanges => "request_changes" }
}

model! {
    Workspace {
        id: String,
        name: String,
        created_at: String,
        updated_at: String,
        tombstoned_at: Option<String>,
    }
}

model! {
    ImportResult {
        workspace_id: String,
        mode: ImportMode,
    }
}

model! {
    Member {
        id: String,
        workspace_id: String,
        handle: String,
        kind: MemberKind,
        display_name: Option<String>,
        created_at: String,
        updated_at: String,
        tombstoned_at: Option<String>,
    }
}

model! {
    TokenQuota {
        capability: String,
        max_per_window: i64,
        window_secs: i64,
    }
}

model! {
    /// A mint's answer. `secret` is returned here once and never again.
    MintedToken {
        id: String,
        secret: String,
        workspace_id: String,
        member_id: String,
        capabilities: Vec<String>,
        expires_at: Option<String>,
        quotas: Vec<TokenQuota>,
    }
}

model! {
    /// An agent member and its `maidan.agent.worker` token. `token.secret` is
    /// returned here once and never again.
    CreatedAgent {
        member: Member,
        token: MintedToken,
    }
}

model! {
    /// Token metadata; it never carries the secret.
    TokenSummary {
        id: String,
        workspace_id: String,
        member_id: String,
        label: Option<String>,
        capabilities: Vec<String>,
        created_at: String,
        expires_at: Option<String>,
        revoked_at: Option<String>,
    }
}

model! {
    Channel {
        id: String,
        workspace_id: String,
        name: String,
        private: bool,
        topic: Option<String>,
        created_at: String,
        updated_at: String,
        tombstoned_at: Option<String>,
    }
}

model! {
    Thread {
        id: String,
        channel_id: String,
        parent_thread_id: Option<String>,
        title: Option<String>,
        state: ThreadState,
        assignee_id: Option<String>,
        owner_id: Option<String>,
        /// The member that created it; that member may cancel it.
        created_by: Option<String>,
        assignment_expires_at: Option<String>,
        /// The fencing token [`crate::Client::renew_claim`] takes.
        claim_lease_id: Option<String>,
        work_started_at: Option<String>,
        created_at: String,
        updated_at: String,
        tombstoned_at: Option<String>,
        description: Option<String>,
        /// The status its agent declared, when it declared one.
        status: Option<Value>,
        /// What it is blocked on, when it is.
        block: Option<Value>,
        /// Closed or archived with no approval standing on it.
        closed_without_review: Option<bool>,
        /// Its task attributes, on the reads that report them.
        attributes: Option<TaskAttributes>,
        /// Checks on each tracked pull request (a single-thread read).
        #[serde(default)]
        ci: Vec<PullCi>,
        /// Why an open thread is kept off the queue, when it is.
        withheld: Option<ThreadWithheld>,
        /// Change notices on it, newest first (a single-thread read).
        notices: Option<Vec<Value>>,
        /// On a plan parent, how far its children have got.
        plan_state: Option<Value>,
        /// When the holder of a live lease last showed progress.
        last_progress_at: Option<String>,
        stalled: Option<bool>,
        /// A wait on a person, when there is one.
        human_wait: Option<Value>,
        /// Where the work stands, as the last holder that wrote a checkpoint
        /// left it (a single-thread read, a claim answer and the context pack).
        checkpoint: Option<ClaimCheckpoint>,
    }
}

model! {
    /// Where the work on a task stands, in its last writer's own words.
    ClaimCheckpoint {
        done: Option<String>,
        remaining: Option<String>,
        next_step: Option<String>,
        /// The branch the work so far is pushed to.
        branch: Option<String>,
        /// The last commit pushed, as a full SHA.
        head_sha: Option<String>,
        written_by: String,
        written_at: String,
        /// Whether the claim it was written under holds the task now.
        current_claim: bool,
        /// How far to trust it: nothing has checked these words.
        provenance: String,
    }
}

model! {
    /// What kind of work a task is and who it is routed to.
    TaskAttributes {
        /// `change`, `plan` or `review`.
        kind: String,
        threat_model: bool,
        /// `unattended`, `session` or `human`.
        engine: Option<String>,
        /// `S`, `M` or `L`.
        size: Option<String>,
        /// How a reviewer verifies the task.
        acceptance: Option<String>,
        /// The Linear issue it is for, such as `ENG-123`.
        linear_issue: Option<String>,
        /// The change's review tier, `A` or `B`; unset counts as B.
        tier: Option<String>,
        /// The service lane it may run in, `batch` or `flex`; unset runs at standard rates.
        lane: Option<String>,
        /// A label on a review child the server spawned; nothing routes on it. Server-set.
        review_family: Option<String>,
        /// The provider family that wrote the change a review task reviews.
        author_family: Option<String>,
        /// The repository the task changes, as `owner/name`.
        repo: Option<String>,
        /// The member `claim_next` hands the task to first, until `prefer_until`.
        preferred_claimant: Option<String>,
        /// When the preferred claimant's turn ends (RFC 3339); at most an hour after it is set.
        prefer_until: Option<String>,
    }
}

model! {
    /// A content-addressed pin (`maidan:event/{id}` plus its hash).
    StrongRef {
        uri: String,
        content_hash: String,
    }
}

/// A claim: the thread's fields at the top level, plus the pin. Derefs to the
/// [`Thread`], so `claim.id` reads the thread's id.
///
/// Hand-written rather than `model!`: a second flattened map beside `thread`
/// would receive every thread member too. Unknown members land in
/// `thread.extra`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct ClaimedThread {
    #[serde(flatten)]
    pub thread: Thread,
    pub pin: StrongRef,
}

impl ClaimedThread {
    /// See [`Workspace::unknown_members`].
    pub fn unknown_members(&self) -> Vec<String> {
        let mut out = Vec::new();
        self.thread.unknown("ClaimedThread", &mut out);
        self.pin.unknown("ClaimedThread.pin", &mut out);
        out
    }
}

impl std::ops::Deref for ClaimedThread {
    type Target = Thread;
    fn deref(&self) -> &Thread {
        &self.thread
    }
}

model! {
    /// What [`crate::Client::release_own_claims`] gave back to the queue, in
    /// thread id order.
    ReleasedClaims {
        released: Vec<String>,
    }
}

model! {
    ThreadResult {
        thread_id: String,
        /// The producer's JSON, as it was set.
        result: Value,
        produced_by: String,
        produced_at: String,
        /// On `get_result`: one word for every `deliver_to` target together
        /// (`failed`, `pending`, `delivered`, `skipped` or `not_routable`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        delivery_state: Option<String>,
        /// On `get_result`: each target's delivery row.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        deliveries: Option<Vec<ResultDelivery>>,
    }
}

model! {
    /// One `deliver_to` target's delivery of a result.
    ResultDelivery {
        id: String,
        thread_id: String,
        surface: String,
        selector: String,
        status: String,
        armed_revision: String,
        #[serde(default)]
        delivered_revision: Option<String>,
        attempts: i64,
        #[serde(default)]
        last_error: Option<String>,
        #[serde(default)]
        external_ref: Option<String>,
        #[serde(default)]
        head_sha: Option<String>,
        #[serde(default)]
        pr_number: Option<i64>,
        #[serde(default)]
        pr_url: Option<String>,
        #[serde(default)]
        delivery_warnings: Option<Vec<Value>>,
        created_at: String,
        updated_at: String,
    }
}

model! {
    /// A structured message block, discriminated by `block_type` (`text`,
    /// `code`, `tool_use`, `tool_result`, `resource_link`); each type sets its
    /// own fields.
    ContentBlock {
        #[serde(rename = "type")]
        block_type: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        code: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        language: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        input: Option<Value>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tool_use_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        content: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        is_error: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        uri: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mime_type: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
    }
}

model! {
    Message {
        id: String,
        thread_id: String,
        author_id: String,
        body: String,
        content: Option<Vec<ContentBlock>>,
        metadata: Option<Value>,
        posted_at: String,
        edited_at: Option<String>,
        tombstoned_at: Option<String>,
    }
}

model! {
    Artifact {
        id: String,
        sha256: String,
        size_bytes: i64,
        kind: ArtifactKind,
        mime_type: Option<String>,
        uploaded_by: Option<String>,
        created_at: String,
        tombstoned_at: Option<String>,
    }
}

model! {
    MessageEditView {
        id: i64,
        message_id: String,
        editor_id: String,
        edited_at: String,
        /// Sent only with `include_edits=true`.
        body_before: Option<String>,
        body_after: Option<String>,
    }
}

model! {
    Reference {
        id: String,
        src_kind: RefSide,
        src_id: String,
        dst_kind: RefSide,
        dst_id: String,
        relation: String,
        created_at: String,
    }
}

model! {
    ThreadTransition {
        id: String,
        thread_id: String,
        from_state: ThreadState,
        to_state: ThreadState,
        actor_id: String,
        occurred_at: String,
    }
}

model! {
    /// Stable thread fields. State and the lease are not here.
    ThreadBrief {
        title: Option<String>,
        parent_thread_id: Option<String>,
        owner_id: Option<String>,
        #[serde(default)]
        required_skills: Vec<String>,
        /// Its task attributes. Absent from an as-of pack.
        attributes: Option<TaskAttributes>,
        created_at: String,
    }
}

model! {
    AcceptedDecision {
        thread_id: String,
        state: ThreadState,
        title: Option<String>,
        produced_by: String,
        produced_at: String,
        result_kind: Option<String>,
        status: Option<String>,
        summary: Option<String>,
    }
}

model! {
    ThreadReview {
        thread_id: String,
        reviewer_id: String,
        actor_id: Option<String>,
        decision: ReviewDecision,
        note: Option<String>,
        dismissed_at: Option<String>,
        /// Root of the review packet an approval was given against.
        evidence_root: Option<String>,
        head_sha: Option<String>,
        created_at: String,
        updated_at: String,
    }
}

model! {
    GlossaryTerm {
        id: String,
        workspace_id: String,
        term: String,
        definition: String,
        aliases: Vec<String>,
        created_by: String,
        created_at: String,
        updated_at: String,
    }
}

model! {
    PackElision {
        elided_message_count: i64,
        elided_token_estimate: i64,
        first_elided_id: String,
        last_elided_id: String,
        summary: String,
    }
}

model! {
    ParentGrounding {
        thread_id: String,
        state: ThreadState,
        title: Option<String>,
        opening_message: Option<Message>,
        latest_result: Option<Value>,
    }
}

model! {
    /// `GET /threads/{id}/context`: one canonical pack. Stable fields, then the tail.
    ThreadContext {
        workspace_id: String,
        channel_id: String,
        thread_id: String,
        thread: ThreadBrief,
        messages: Vec<Message>,
        message_edits: Vec<MessageEditView>,
        references: Vec<Reference>,
        artifacts: Vec<Artifact>,
        transitions: Vec<ThreadTransition>,
        state: ThreadState,
        updated_at: String,
        prefix_sha256: String,
        prefix_bytes: u64,
        #[serde(default)]
        glossary: Vec<GlossaryTerm>,
        #[serde(default)]
        accepted_decisions: Vec<AcceptedDecision>,
        #[serde(default)]
        change_requests: Vec<ThreadReview>,
        assignee_id: Option<String>,
        assignment_expires_at: Option<String>,
        claim_lease_id: Option<String>,
        work_started_at: Option<String>,
        elision: Option<PackElision>,
        parent_grounding: Option<ParentGrounding>,
        as_of: Option<i64>,
        next_message_cursor: Option<String>,
        /// What the last holder that wrote a checkpoint left for the next one.
        checkpoint: Option<ClaimCheckpoint>,
    }
}

model! {
    /// A row of `GET /workspaces/{id}/events`. `payload` is the event itself,
    /// shaped by `kind`.
    StoredEvent {
        #[serde(rename = "$type")]
        event_type: String,
        id: i64,
        lsn: i64,
        kind: String,
        workspace_id: Option<String>,
        channel_id: Option<String>,
        thread_id: Option<String>,
        payload: Value,
        occurred_at: String,
        prev_hash: String,
        content_hash: String,
        content_key: Option<String>,
        traceparent: Option<String>,
        tracestate: Option<String>,
    }
}

model! {
    /// Where the checks on a tracked pull request stand.
    PullCi {
        /// Lowercase `owner/name`.
        repo: String,
        pull_number: i64,
        head_sha: String,
        /// `pending`, `success`, `failure` or `unreadable`.
        status: String,
        #[serde(default)]
        failing_jobs: Vec<String>,
        #[serde(default)]
        gate_reasons: Vec<String>,
        log_tail: Option<String>,
        merge_queue: Option<MergeQueue>,
        merge_state: Option<String>,
        #[serde(default)]
        missing_checks: Vec<String>,
        #[serde(default)]
        unresolved_thread_links: Vec<ReviewThreadLink>,
        unresolved_threads: Option<i64>,
        updated_at: String,
    }
}

model! {
    /// Where a pull request stands with its base branch's merge queue.
    MergeQueue {
        /// `ready_to_merge`, `queued`, `dequeued` or `landed`.
        state: String,
        reason: Option<String>,
    }
}

model! {
    /// An unresolved review thread on a pull request.
    ReviewThreadLink {
        url: String,
        author: Option<String>,
    }
}

model! {
    /// Why a thread is withheld from claims.
    ThreadWithheld {
        /// `duplicate_of`: a live duplicate of another task.
        reason: String,
        /// The original task, when the caller may read it.
        thread: Option<String>,
    }
}

model! {
    /// The evidence a reviewer is shown. An approval names its `evidence_root`.
    ReviewPacket {
        id: String,
        thread_id: String,
        requested_by: String,
        thread_version: i64,
        /// The evidence manifest (result hash, artifacts, attestation tiers), as sent.
        manifest: Value,
        evidence_root: String,
        /// True when nothing in the packet was checked by the server.
        self_reported_only: bool,
        created_at: String,
    }
}

model! {
    /// Whether a thread has the approvals it needs.
    ReviewStatus {
        required_count: i64,
        approvals: i64,
        approvals_met: bool,
        send_backs: i64,
        max_rounds: i64,
    }
}

open_enum! {
    /// Where an approval gate stands.
    ApprovalGateState {
        Pending => "pending",
        Accepted => "accepted",
        Declined => "declined",
        Cancelled => "cancelled",
    }
}

model! {
    /// A held gate a person answers.
    ApprovalGate {
        id: String,
        workspace_id: String,
        thread_id: Option<String>,
        requested_by: String,
        prompt: String,
        schema: Option<Value>,
        state: ApprovalGateState,
        content: Option<Value>,
        resolved_by: Option<String>,
        requested_actor_id: Option<String>,
        resolved_actor_id: Option<String>,
        created_at: String,
        resolved_at: Option<String>,
        /// `low`, `medium` or `high`.
        risk: Option<String>,
        decided_via: Option<Value>,
        /// `request`, `review_round_cap` or `failed_claims`.
        kind: Option<String>,
    }
}

model! {
    /// A model's accept waiting on a person's confirmation.
    ModelRequest {
        member_id: String,
        client_name: Option<String>,
        client_version: Option<String>,
        client_id: Option<String>,
        client_source: Option<String>,
        expires_at: String,
    }
}

model! {
    /// A pending gate with the `request_state` its answer must echo.
    ApprovalGateView {
        gate: ApprovalGate,
        request_state: String,
        model_request: Option<ModelRequest>,
    }
}

open_enum! {
    /// Whether a footprint excludes overlapping work.
    FootprintMode { Exclusive => "exclusive", Shared => "shared" }
}

open_enum! {
    /// What a footprint item names.
    FootprintKind {
        Path => "path",
        Glob => "glob",
        Crate => "crate",
        Lane => "lane",
        Branch => "branch",
        Slot => "slot",
    }
}

model! {
    FootprintItem {
        kind: FootprintKind,
        value: String,
    }
}

impl FootprintItem {
    pub fn new(kind: FootprintKind, value: impl Into<String>) -> Self {
        Self {
            kind,
            value: value.into(),
            extra: Map::new(),
        }
    }
}

model! {
    /// What a thread will touch; `claim_next` reads it before handing the
    /// thread out.
    Footprint {
        repo: String,
        mode: FootprintMode,
        items: Vec<FootprintItem>,
    }
}

impl Footprint {
    pub fn new(repo: impl Into<String>, mode: FootprintMode, items: Vec<FootprintItem>) -> Self {
        Self {
            repo: repo.into(),
            mode,
            items,
            extra: Map::new(),
        }
    }
}

model! {
    /// Lets a delegate act for a subject within `capabilities` until `expires_at`.
    DelegationGrant {
        id: String,
        workspace_id: String,
        subject_id: String,
        delegate_id: String,
        capabilities: Vec<String>,
        purpose: String,
        authorized_by: String,
        expires_at: String,
        revoked_at: Option<String>,
        created_at: String,
    }
}

model! {
    /// A grant exchanged for a token. `token.secret` is returned here once.
    DelegatedToken {
        grant_id: String,
        delegate_id: String,
        token: MintedToken,
    }
}
