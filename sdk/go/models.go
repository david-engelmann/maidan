package maidan

import (
	"encoding/json"
	"time"
)

// Response models, from the server's OpenAPI schemas. encoding/json ignores
// members a struct does not declare, so a field added to the server does not
// break a client. A string enum is a named string type: the constants are the
// values the server sends today, and any other value still decodes.

// ThreadState is a thread's FSM state.
type ThreadState string

const (
	ThreadOpen     ThreadState = "open"
	ThreadInReview ThreadState = "in_review"
	ThreadClosed   ThreadState = "closed"
	ThreadArchived ThreadState = "archived"
)

// MemberKind says whether a member is a person or an agent.
type MemberKind string

const (
	MemberHuman MemberKind = "human"
	MemberAgent MemberKind = "agent"
)

// ArtifactKind classifies an uploaded artifact.
type ArtifactKind string

const (
	ArtifactScreenshot      ArtifactKind = "screenshot"
	ArtifactRecording       ArtifactKind = "recording"
	ArtifactTranscript      ArtifactKind = "transcript"
	ArtifactCodeDump        ArtifactKind = "code_dump"
	ArtifactAttachment      ArtifactKind = "attachment"
	ArtifactContextSnapshot ArtifactKind = "context_snapshot"
)

// ImportMode is how a workspace import treats ids: "new" remaps them,
// "restore" keeps them.
type ImportMode string

const (
	ImportNew     ImportMode = "new"
	ImportRestore ImportMode = "restore"
)

// RefSide is one end of a Reference.
type RefSide string

const (
	RefThread  RefSide = "thread"
	RefMessage RefSide = "message"
)

// ReviewDecision is a reviewer's verdict.
type ReviewDecision string

const (
	ReviewApprove        ReviewDecision = "approve"
	ReviewRequestChanges ReviewDecision = "request_changes"
)

type Workspace struct {
	ID           string     `json:"id"`
	Name         string     `json:"name"`
	CreatedAt    time.Time  `json:"created_at"`
	UpdatedAt    time.Time  `json:"updated_at"`
	TombstonedAt *time.Time `json:"tombstoned_at,omitempty"`
}

type ImportResult struct {
	WorkspaceID string     `json:"workspace_id"`
	Mode        ImportMode `json:"mode"`
}

type Member struct {
	ID           string     `json:"id"`
	WorkspaceID  string     `json:"workspace_id"`
	Handle       string     `json:"handle"`
	Kind         MemberKind `json:"kind"`
	DisplayName  *string    `json:"display_name,omitempty"`
	CreatedAt    time.Time  `json:"created_at"`
	UpdatedAt    time.Time  `json:"updated_at"`
	TombstonedAt *time.Time `json:"tombstoned_at,omitempty"`
}

type TokenQuota struct {
	Capability   string `json:"capability"`
	MaxPerWindow int    `json:"max_per_window"`
	WindowSecs   int64  `json:"window_secs"`
}

// MintedToken is a mint's answer. Secret is returned here once and never again.
type MintedToken struct {
	ID           string       `json:"id"`
	Secret       string       `json:"secret"`
	WorkspaceID  string       `json:"workspace_id"`
	MemberID     string       `json:"member_id"`
	Capabilities []string     `json:"capabilities"`
	ExpiresAt    *time.Time   `json:"expires_at,omitempty"`
	Quotas       []TokenQuota `json:"quotas"`
}

// CreatedAgent is an agent member and its maidan.agent.worker token.
// Token.Secret is returned here once and never again.
type CreatedAgent struct {
	Member Member      `json:"member"`
	Token  MintedToken `json:"token"`
}

// TokenSummary is token metadata; it never carries the secret.
type TokenSummary struct {
	ID           string     `json:"id"`
	WorkspaceID  string     `json:"workspace_id"`
	MemberID     string     `json:"member_id"`
	Label        *string    `json:"label,omitempty"`
	Capabilities []string   `json:"capabilities"`
	CreatedAt    time.Time  `json:"created_at"`
	ExpiresAt    *time.Time `json:"expires_at,omitempty"`
	RevokedAt    *time.Time `json:"revoked_at,omitempty"`
}

type Channel struct {
	ID           string     `json:"id"`
	WorkspaceID  string     `json:"workspace_id"`
	Name         string     `json:"name"`
	Private      bool       `json:"private"`
	Topic        *string    `json:"topic,omitempty"`
	CreatedAt    time.Time  `json:"created_at"`
	UpdatedAt    time.Time  `json:"updated_at"`
	TombstonedAt *time.Time `json:"tombstoned_at,omitempty"`
}

type Thread struct {
	ID             string      `json:"id"`
	ChannelID      string      `json:"channel_id"`
	ParentThreadID *string     `json:"parent_thread_id,omitempty"`
	Title          *string     `json:"title,omitempty"`
	State          ThreadState `json:"state"`
	AssigneeID     *string     `json:"assignee_id,omitempty"`
	OwnerID        *string     `json:"owner_id,omitempty"`
	// CreatedBy is the member that created it; that member may cancel it.
	CreatedBy           *string    `json:"created_by,omitempty"`
	AssignmentExpiresAt *time.Time `json:"assignment_expires_at,omitempty"`
	// ClaimLeaseID is the fencing token RenewClaim takes.
	ClaimLeaseID  *string    `json:"claim_lease_id,omitempty"`
	WorkStartedAt *time.Time `json:"work_started_at,omitempty"`
	CreatedAt     time.Time  `json:"created_at"`
	UpdatedAt     time.Time  `json:"updated_at"`
	TombstonedAt  *time.Time `json:"tombstoned_at,omitempty"`
	Description   *string    `json:"description,omitempty"`
	// Status is the status its agent declared, when it declared one.
	Status json.RawMessage `json:"status,omitempty"`
	// Block is what it is blocked on, when it is.
	Block json.RawMessage `json:"block,omitempty"`
	// ClosedWithoutReview is set when it closed with no approval standing on it.
	ClosedWithoutReview bool `json:"closed_without_review,omitempty"`
	// Attributes are its task attributes, on the reads that report them.
	Attributes *TaskAttributes `json:"attributes,omitempty"`
	// CI is where the checks stand on each tracked pull request (a single-thread read).
	CI []PullCi `json:"ci,omitempty"`
	// Withheld is why an open thread is kept off the queue, when it is.
	Withheld *ThreadWithheld `json:"withheld,omitempty"`
	// Notices are the change notices on it, newest first (a single-thread read).
	Notices []json.RawMessage `json:"notices,omitempty"`
	// PlanState is, on a plan parent, how far its children have got.
	PlanState json.RawMessage `json:"plan_state,omitempty"`
	// LastProgressAt is when the holder of a live lease last showed progress.
	LastProgressAt *time.Time `json:"last_progress_at,omitempty"`
	Stalled        bool       `json:"stalled,omitempty"`
	// HumanWait is a wait on a person, when there is one.
	HumanWait json.RawMessage `json:"human_wait,omitempty"`
	// Checkpoint is where the work stands, as the last holder that wrote one
	// left it (a single-thread read, a claim answer and the context pack).
	Checkpoint *ClaimCheckpoint `json:"checkpoint,omitempty"`
}

// ClaimCheckpoint is where the work on a task stands, in its last writer's own
// words.
type ClaimCheckpoint struct {
	Done      *string `json:"done,omitempty"`
	Remaining *string `json:"remaining,omitempty"`
	NextStep  *string `json:"next_step,omitempty"`
	// Branch is the branch the work so far is pushed to.
	Branch *string `json:"branch,omitempty"`
	// HeadSHA is the last commit pushed, as a full SHA.
	HeadSHA   *string   `json:"head_sha,omitempty"`
	WrittenBy string    `json:"written_by"`
	WrittenAt time.Time `json:"written_at"`
	// CurrentClaim is whether the claim it was written under holds the task now.
	CurrentClaim bool `json:"current_claim"`
	// Provenance is how far to trust it: nothing has checked these words.
	Provenance string `json:"provenance"`
}

// TaskAttributes say what kind of work a task is and who it is routed to.
type TaskAttributes struct {
	// Kind is change, plan or review.
	Kind        string `json:"kind"`
	ThreatModel bool   `json:"threat_model"`
	// Engine is pi, session or human.
	Engine *string `json:"engine,omitempty"`
	// Size is S, M or L.
	Size *string `json:"size,omitempty"`
	// Acceptance is how a reviewer verifies the task.
	Acceptance *string `json:"acceptance,omitempty"`
	// LinearIssue is the Linear issue it is for, such as ENG-123.
	LinearIssue *string `json:"linear_issue,omitempty"`
	// Tier is the change's review tier, A or B; unset counts as B.
	Tier *string `json:"tier,omitempty"`
	// Lane is the service lane it may run in, batch or flex; unset runs at standard rates.
	Lane *string `json:"lane,omitempty"`
	// ReviewFamily labels a review child the server spawned; nothing routes on it. Server-set.
	ReviewFamily *string `json:"review_family,omitempty"`
	// AuthorFamily is the provider family that wrote the change a review task reviews.
	AuthorFamily *string `json:"author_family,omitempty"`
	// Repo is the repository the task changes, as owner/name.
	Repo *string `json:"repo,omitempty"`
	// PreferredClaimant is the member claim_next hands the task to first, until PreferUntil.
	PreferredClaimant *string `json:"preferred_claimant,omitempty"`
	// PreferUntil is when the preferred claimant's turn ends; at most an hour after it is set.
	PreferUntil *time.Time `json:"prefer_until,omitempty"`
}

// StrongRef is a content-addressed pin (maidan:event/{id} plus its hash).
type StrongRef struct {
	URI         string `json:"uri"`
	ContentHash string `json:"content_hash"`
}

// ClaimedThread is a claim: the thread's fields at the top level, plus the pin.
type ClaimedThread struct {
	Thread
	Pin StrongRef `json:"pin"`
}

// ReleasedClaims is what ReleaseOwnClaims gave back to the queue, in thread
// id order.
type ReleasedClaims struct {
	Released []string `json:"released"`
}

type ThreadResult struct {
	ThreadID string `json:"thread_id"`
	// Result is the producer's JSON as it was set; unmarshal it into your type.
	Result     json.RawMessage `json:"result"`
	ProducedBy string          `json:"produced_by"`
	ProducedAt time.Time       `json:"produced_at"`
	// DeliveryState is set on GetResult: one word for every deliver_to target
	// together (failed, pending, delivered, skipped or not_routable).
	DeliveryState string `json:"delivery_state,omitempty"`
	// Deliveries is set on GetResult: each target's delivery row.
	Deliveries []ResultDelivery `json:"deliveries,omitempty"`
}

// ResultDelivery is one deliver_to target's delivery of a result.
type ResultDelivery struct {
	ID                string     `json:"id"`
	ThreadID          string     `json:"thread_id"`
	Surface           string     `json:"surface"`
	Selector          string     `json:"selector"`
	Status            string     `json:"status"`
	ArmedRevision     time.Time  `json:"armed_revision"`
	DeliveredRevision *time.Time `json:"delivered_revision,omitempty"`
	Attempts          int64      `json:"attempts"`
	LastError         *string    `json:"last_error,omitempty"`
	ExternalRef       *string    `json:"external_ref,omitempty"`
	HeadSHA           *string    `json:"head_sha,omitempty"`
	PRNumber          *int64     `json:"pr_number,omitempty"`
	PRURL             *string    `json:"pr_url,omitempty"`
	DeliveryWarnings  []any      `json:"delivery_warnings,omitempty"`
	CreatedAt         time.Time  `json:"created_at"`
	UpdatedAt         time.Time  `json:"updated_at"`
}

// ContentBlock is a structured message block, discriminated by Type ("text",
// "code", "tool_use", "tool_result", "resource_link"); each type sets its own
// fields.
type ContentBlock struct {
	Type      string          `json:"type"`
	Text      string          `json:"text,omitempty"`
	Code      string          `json:"code,omitempty"`
	Language  *string         `json:"language,omitempty"`
	ID        string          `json:"id,omitempty"`
	Name      string          `json:"name,omitempty"`
	Input     json.RawMessage `json:"input,omitempty"`
	ToolUseID string          `json:"tool_use_id,omitempty"`
	Content   string          `json:"content,omitempty"`
	IsError   bool            `json:"is_error,omitempty"`
	URI       string          `json:"uri,omitempty"`
	MimeType  *string         `json:"mime_type,omitempty"`
	Title     *string         `json:"title,omitempty"`
}

type Message struct {
	ID           string         `json:"id"`
	ThreadID     string         `json:"thread_id"`
	AuthorID     string         `json:"author_id"`
	Body         string         `json:"body"`
	Content      []ContentBlock `json:"content,omitempty"`
	Metadata     map[string]any `json:"metadata,omitempty"`
	PostedAt     time.Time      `json:"posted_at"`
	EditedAt     *time.Time     `json:"edited_at,omitempty"`
	TombstonedAt *time.Time     `json:"tombstoned_at,omitempty"`
}

type Artifact struct {
	ID           string       `json:"id"`
	SHA256       string       `json:"sha256"`
	SizeBytes    int64        `json:"size_bytes"`
	Kind         ArtifactKind `json:"kind"`
	MimeType     *string      `json:"mime_type,omitempty"`
	UploadedBy   *string      `json:"uploaded_by,omitempty"`
	CreatedAt    time.Time    `json:"created_at"`
	TombstonedAt *time.Time   `json:"tombstoned_at,omitempty"`
}

type MessageEditView struct {
	ID        int64     `json:"id"`
	MessageID string    `json:"message_id"`
	EditorID  string    `json:"editor_id"`
	EditedAt  time.Time `json:"edited_at"`
	// BodyBefore and BodyAfter are sent only with include_edits=true.
	BodyBefore *string `json:"body_before,omitempty"`
	BodyAfter  *string `json:"body_after,omitempty"`
}

type Reference struct {
	ID        string    `json:"id"`
	SrcKind   RefSide   `json:"src_kind"`
	SrcID     string    `json:"src_id"`
	DstKind   RefSide   `json:"dst_kind"`
	DstID     string    `json:"dst_id"`
	Relation  string    `json:"relation"`
	CreatedAt time.Time `json:"created_at"`
}

type ThreadTransition struct {
	ID         string      `json:"id"`
	ThreadID   string      `json:"thread_id"`
	FromState  ThreadState `json:"from_state"`
	ToState    ThreadState `json:"to_state"`
	ActorID    string      `json:"actor_id"`
	OccurredAt time.Time   `json:"occurred_at"`
}

// ThreadBrief is the stable thread fields. State and the lease are not here.
type ThreadBrief struct {
	Title          *string  `json:"title,omitempty"`
	ParentThreadID *string  `json:"parent_thread_id,omitempty"`
	OwnerID        *string  `json:"owner_id,omitempty"`
	RequiredSkills []string `json:"required_skills,omitempty"`
	// Attributes are its task attributes. Absent from an as-of pack.
	Attributes *TaskAttributes `json:"attributes,omitempty"`
	CreatedAt  time.Time       `json:"created_at"`
}

type AcceptedDecision struct {
	ThreadID   string      `json:"thread_id"`
	State      ThreadState `json:"state"`
	Title      *string     `json:"title,omitempty"`
	ProducedBy string      `json:"produced_by"`
	ProducedAt time.Time   `json:"produced_at"`
	ResultKind *string     `json:"result_kind,omitempty"`
	Status     *string     `json:"status,omitempty"`
	Summary    *string     `json:"summary,omitempty"`
}

type ThreadReview struct {
	ThreadID     string         `json:"thread_id"`
	ReviewerID   string         `json:"reviewer_id"`
	ActorID      *string        `json:"actor_id,omitempty"`
	Decision     ReviewDecision `json:"decision"`
	Note         *string        `json:"note,omitempty"`
	DismissedAt  *time.Time     `json:"dismissed_at,omitempty"`
	EvidenceRoot *string        `json:"evidence_root,omitempty"`
	HeadSHA      *string        `json:"head_sha,omitempty"`
	CreatedAt    time.Time      `json:"created_at"`
	UpdatedAt    time.Time      `json:"updated_at"`
}

// ReviewPacket is the evidence a reviewer is shown. An approval names its
// EvidenceRoot. Manifest is the evidence manifest as sent.
type ReviewPacket struct {
	ID               string          `json:"id"`
	ThreadID         string          `json:"thread_id"`
	RequestedBy      string          `json:"requested_by"`
	ThreadVersion    int64           `json:"thread_version"`
	Manifest         json.RawMessage `json:"manifest"`
	EvidenceRoot     string          `json:"evidence_root"`
	SelfReportedOnly bool            `json:"self_reported_only"`
	CreatedAt        time.Time       `json:"created_at"`
}

// ReviewStatus says whether a thread has the approvals it needs.
type ReviewStatus struct {
	RequiredCount int64 `json:"required_count"`
	Approvals     int64 `json:"approvals"`
	ApprovalsMet  bool  `json:"approvals_met"`
	SendBacks     int64 `json:"send_backs"`
	MaxRounds     int64 `json:"max_rounds"`
}

// ApprovalGate is a held gate. State is "pending", "accepted", "declined" or
// "cancelled"; Risk "low", "medium" or "high"; Kind "request",
// "review_round_cap" or "failed_claims".
type ApprovalGate struct {
	ID               string     `json:"id"`
	WorkspaceID      string     `json:"workspace_id"`
	ThreadID         *string    `json:"thread_id"`
	RequestedBy      string     `json:"requested_by"`
	Prompt           string     `json:"prompt"`
	Schema           any        `json:"schema"`
	State            string     `json:"state"`
	Content          any        `json:"content"`
	ResolvedBy       *string    `json:"resolved_by"`
	RequestedActorID *string    `json:"requested_actor_id,omitempty"`
	ResolvedActorID  *string    `json:"resolved_actor_id,omitempty"`
	CreatedAt        time.Time  `json:"created_at"`
	ResolvedAt       *time.Time `json:"resolved_at"`
	Risk             string     `json:"risk,omitempty"`
	DecidedVia       any        `json:"decided_via,omitempty"`
	Kind             string     `json:"kind,omitempty"`
}

// ModelRequest is a model's accept waiting on a person's confirmation.
type ModelRequest struct {
	MemberID      string    `json:"member_id"`
	ClientName    *string   `json:"client_name,omitempty"`
	ClientVersion *string   `json:"client_version,omitempty"`
	ClientID      *string   `json:"client_id,omitempty"`
	ClientSource  *string   `json:"client_source,omitempty"`
	ExpiresAt     time.Time `json:"expires_at"`
}

// ApprovalGateView is a pending gate with the RequestState its answer must echo.
type ApprovalGateView struct {
	Gate         ApprovalGate  `json:"gate"`
	RequestState string        `json:"request_state"`
	ModelRequest *ModelRequest `json:"model_request,omitempty"`
}

// FootprintMode is whether a footprint excludes overlapping work.
type FootprintMode string

const (
	FootprintExclusive FootprintMode = "exclusive"
	FootprintShared    FootprintMode = "shared"
)

// FootprintKind is what a footprint item names.
type FootprintKind string

const (
	FootprintPath   FootprintKind = "path"
	FootprintGlob   FootprintKind = "glob"
	FootprintCrate  FootprintKind = "crate"
	FootprintLane   FootprintKind = "lane"
	FootprintBranch FootprintKind = "branch"
	FootprintSlot   FootprintKind = "slot"
)

type FootprintItem struct {
	Kind  FootprintKind `json:"kind"`
	Value string        `json:"value"`
}

// Footprint is what a thread will touch; claim_next reads it before handing
// the thread out.
type Footprint struct {
	Repo  string          `json:"repo"`
	Mode  FootprintMode   `json:"mode"`
	Items []FootprintItem `json:"items"`
}

// DelegationGrant lets a delegate act for a subject within Capabilities until
// ExpiresAt.
type DelegationGrant struct {
	ID           string     `json:"id"`
	WorkspaceID  string     `json:"workspace_id"`
	SubjectID    string     `json:"subject_id"`
	DelegateID   string     `json:"delegate_id"`
	Capabilities []string   `json:"capabilities"`
	Purpose      string     `json:"purpose"`
	AuthorizedBy string     `json:"authorized_by"`
	ExpiresAt    time.Time  `json:"expires_at"`
	RevokedAt    *time.Time `json:"revoked_at"`
	CreatedAt    time.Time  `json:"created_at"`
}

// DelegatedToken is a grant exchanged for a token. Token.Secret is returned
// here once.
type DelegatedToken struct {
	GrantID    string      `json:"grant_id"`
	DelegateID string      `json:"delegate_id"`
	Token      MintedToken `json:"token"`
}

type GlossaryTerm struct {
	ID          string    `json:"id"`
	WorkspaceID string    `json:"workspace_id"`
	Term        string    `json:"term"`
	Definition  string    `json:"definition"`
	Aliases     []string  `json:"aliases"`
	CreatedBy   string    `json:"created_by"`
	CreatedAt   time.Time `json:"created_at"`
	UpdatedAt   time.Time `json:"updated_at"`
}

type PackElision struct {
	ElidedMessageCount  int64  `json:"elided_message_count"`
	ElidedTokenEstimate int64  `json:"elided_token_estimate"`
	FirstElidedID       string `json:"first_elided_id"`
	LastElidedID        string `json:"last_elided_id"`
	Summary             string `json:"summary"`
}

type ParentGrounding struct {
	ThreadID       string          `json:"thread_id"`
	State          ThreadState     `json:"state"`
	Title          *string         `json:"title,omitempty"`
	OpeningMessage *Message        `json:"opening_message,omitempty"`
	LatestResult   json.RawMessage `json:"latest_result,omitempty"`
}

// ThreadContext is GET /threads/{id}/context: the context pack a claimer reads.
type ThreadContext struct {
	WorkspaceID         string             `json:"workspace_id"`
	ChannelID           string             `json:"channel_id"`
	ThreadID            string             `json:"thread_id"`
	Thread              ThreadBrief        `json:"thread"`
	Messages            []Message          `json:"messages"`
	MessageEdits        []MessageEditView  `json:"message_edits"`
	References          []Reference        `json:"references"`
	Artifacts           []Artifact         `json:"artifacts"`
	Transitions         []ThreadTransition `json:"transitions"`
	State               ThreadState        `json:"state"`
	UpdatedAt           time.Time          `json:"updated_at"`
	PrefixSHA256        string             `json:"prefix_sha256"`
	PrefixBytes         uint64             `json:"prefix_bytes"`
	Glossary            []GlossaryTerm     `json:"glossary,omitempty"`
	AcceptedDecisions   []AcceptedDecision `json:"accepted_decisions,omitempty"`
	ChangeRequests      []ThreadReview     `json:"change_requests,omitempty"`
	AssigneeID          *string            `json:"assignee_id,omitempty"`
	AssignmentExpiresAt *time.Time         `json:"assignment_expires_at,omitempty"`
	ClaimLeaseID        *string            `json:"claim_lease_id,omitempty"`
	WorkStartedAt       *time.Time         `json:"work_started_at,omitempty"`
	Elision             *PackElision       `json:"elision,omitempty"`
	ParentGrounding     *ParentGrounding   `json:"parent_grounding,omitempty"`
	AsOf                *int64             `json:"as_of,omitempty"`
	NextMessageCursor   *string            `json:"next_message_cursor,omitempty"`
	// Checkpoint is what the last holder that wrote one left for the next.
	Checkpoint *ClaimCheckpoint `json:"checkpoint,omitempty"`
}

// StoredEvent is a row of GET /workspaces/{id}/events. Payload is the event
// itself, shaped by Kind.
type StoredEvent struct {
	Type        string          `json:"$type"`
	ID          int64           `json:"id"`
	LSN         int64           `json:"lsn"`
	Kind        string          `json:"kind"`
	WorkspaceID *string         `json:"workspace_id,omitempty"`
	ChannelID   *string         `json:"channel_id,omitempty"`
	ThreadID    *string         `json:"thread_id,omitempty"`
	Payload     json.RawMessage `json:"payload"`
	OccurredAt  time.Time       `json:"occurred_at"`
	PrevHash    string          `json:"prev_hash"`
	ContentHash string          `json:"content_hash"`
	ContentKey  *string         `json:"content_key,omitempty"`
	Traceparent *string         `json:"traceparent,omitempty"`
	Tracestate  *string         `json:"tracestate,omitempty"`
}

// PullCi is where the checks on a tracked pull request stand, as the change sweep last read them.
type PullCi struct {
	Repo                  string             `json:"repo"`
	PullNumber            int64              `json:"pull_number"`
	HeadSHA               string             `json:"head_sha"`
	Status                string             `json:"status"`
	FailingJobs           []string           `json:"failing_jobs,omitempty"`
	GateReasons           []string           `json:"gate_reasons,omitempty"`
	LogTail               *string            `json:"log_tail,omitempty"`
	MergeQueue            *MergeQueue        `json:"merge_queue,omitempty"`
	MergeState            *string            `json:"merge_state,omitempty"`
	MissingChecks         []string           `json:"missing_checks,omitempty"`
	UnresolvedThreadLinks []ReviewThreadLink `json:"unresolved_thread_links,omitempty"`
	UnresolvedThreads     int64              `json:"unresolved_threads,omitempty"`
	UpdatedAt             time.Time          `json:"updated_at"`
}

// MergeQueue is where a pull request stands with its base branch's merge queue.
type MergeQueue struct {
	State  string  `json:"state"`
	Reason *string `json:"reason,omitempty"`
}

// ReviewThreadLink is an unresolved review thread on a pull request.
type ReviewThreadLink struct {
	URL    string  `json:"url"`
	Author *string `json:"author,omitempty"`
}

// ThreadWithheld is why a thread is withheld from claims.
type ThreadWithheld struct {
	// Reason is duplicate_of: a live duplicate of another task.
	Reason string `json:"reason"`
	// Thread is the original task, when the caller may read it.
	Thread *string `json:"thread,omitempty"`
}
