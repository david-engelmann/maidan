// Type declarations for the Maidan v1 client. See docs/Client Contract.md.

// Intent-conveying ID types. The brand is optional so plain strings remain
// assignable (usable now); stricter enforcement is a future refinement.
export type WorkspaceId = string & { readonly __maidan?: "workspace" };
export type ChannelId = string & { readonly __maidan?: "channel" };
export type ThreadId = string & { readonly __maidan?: "thread" };
export type MemberId = string & { readonly __maidan?: "member" };
export type Sha256 = string & { readonly __maidan?: "sha256" };

export interface ClientOptions {
  fetch?: typeof fetch;
  /** WebSocket constructor (global in browser / Node 22+; else pass the `ws` package). */
  WebSocket?: any;
  /**
   * Retries after a failure in transit, 408, 429 (honouring `Retry-After`),
   * 500/502/503/504, or a 409 `idempotency-key-in-flight`. Default 2; 0 turns
   * retries off. Writes carry one `Idempotency-Key` across their attempts.
   */
  maxRetries?: number;
  /** Test seam: how the client waits between attempts. */
  sleep?: (ms: number) => Promise<void>;
}

/** A fresh `Idempotency-Key` (a UUID). */
export declare function newIdempotencyKey(): string;

/** Delay before retry `attempt` (0-based): `Retry-After` if sent, else 0.5s·2^n capped at 8s, jittered. */
export declare function retryDelayMs(
  attempt: number,
  retryAfterHeader?: string | null,
  random?: () => number,
): number;

/** Parse `Maidan-Room-LSN`. Rejects WAL text so this is never a Consistency-Token. */
export declare function parseRoomLsn(value: string | null | undefined): number | undefined;

/** Observable `$type` for an event kind (`message_posted` → `maidan.event.message_posted/1`). */
export declare function eventType(kind: string): string;

/** An RFC 9457 problem body as the server sends it. Unknown members are kept. */
export interface Problem {
  type: string;
  title: string;
  status: number;
  detail: string;
  /** Set on a cursor-too-old 409: refetch, never clamp. */
  must_refetch?: boolean;
  /** On a cursor-too-old 409: the snapshot path covering the pruned prefix. */
  snapshot?: string | null;
  [member: string]: unknown;
}

/** URI prefix of every problem `type` the server emits. */
export declare const PROBLEM_BASE: "https://maidan.world/problems/";

/** The most rows the server returns for one page; the paging helpers ask for no more. */
export declare const MAX_PAGE_SIZE: 500;

/**
 * A failed request. Each problem `type` the server documents has a subclass
 * (catch with `instanceof`); an unknown type is {@link UnknownProblemError}.
 */
export declare class MaidanError extends Error {
  constructor(status: number, problem?: unknown, message?: string);
  status: number;
  /** The problem `type` URI; unset when the body was not a problem. */
  type?: string;
  title?: string;
  /** The problem's `detail`, or the body's text when it was not a problem. */
  detail?: string;
  /** The problem body as sent, unknown members included. */
  problem?: Problem;
  /** Seconds from `Retry-After` (sent on 429 and 503). */
  retryAfter?: number;
  get isConflict(): boolean; // 409
  /** 409 + must_refetch / cursor-too-old — fail loud, never clamp. */
  get isCursorTooOld(): boolean;
  get isForbidden(): boolean; // 403 (missing capability / channel access — not retryable)
  get isRateLimited(): boolean; // 429
}
/** 404 `not-found`. */
export declare class NotFoundError extends MaidanError {}
/** 405 `method-not-allowed`. */
export declare class MethodNotAllowedError extends MaidanError {}
/** 409 `conflict`: the resource's state refuses the change. */
export declare class ConflictError extends MaidanError {}
/** 400 `bad-request`. */
export declare class BadRequestError extends MaidanError {}
/** 401 `unauthorized`: missing or invalid bearer token. */
export declare class UnauthorizedError extends MaidanError {}
/** 401 `invalid-signature` (webhook ingress). */
export declare class InvalidSignatureError extends MaidanError {}
/** 403 `forbidden`: a missing capability or channel access. Not retryable. */
export declare class ForbiddenError extends MaidanError {}
/** 413 `payload-too-large`. */
export declare class PayloadTooLargeError extends MaidanError {}
/** 415 `unsupported-media-type`. */
export declare class UnsupportedMediaTypeError extends MaidanError {}
/** 429 `rate-limited`; see `retryAfter`. */
export declare class RateLimitedError extends MaidanError {}
/** 502 `bad-gateway`. */
export declare class BadGatewayError extends MaidanError {}
/** 500 `internal`. */
export declare class InternalError extends MaidanError {}
/** 503 `overloaded`: refused without running; retry after `retryAfter`. */
export declare class OverloadedError extends MaidanError {}
/** 422 `idempotency-key-reused`: the key was used for a different request. */
export declare class IdempotencyKeyReusedError extends MaidanError {}
/** 409 `idempotency-key-in-flight`: the first request with the key still runs. */
export declare class IdempotencyKeyInFlightError extends MaidanError {}
/** 409 `cursor-too-old`: refetch from `snapshot`, never clamp the cursor. */
export declare class CursorTooOldError extends MaidanError {
  get snapshot(): string | undefined;
}
/** 409 `event-log-broken`: the hash chain failed verification. */
export declare class EventLogBrokenError extends MaidanError {}
/** 422 `unprocessable-entity`: the request parsed but a value is invalid. */
export declare class UnprocessableEntityError extends MaidanError {}
/** 409 `media-quota-exceeded`: the upload would pass the workspace's media quota. */
export declare class MediaQuotaExceededError extends MaidanError {}
/** 409 `footprint-conflict`: the claim's footprint overlaps live claims. */
export declare class FootprintConflictError extends MaidanError {}
/** 409 `plan-conflict`: the plan already has children. */
export declare class PlanConflictError extends MaidanError {}
/** 409 `claim-lost`: the lease is no longer the thread's live claim. */
export declare class ClaimLostError extends MaidanError {}
/** 409 `thread-ended`: the thread is closed or archived, and the write does not apply to it. */
export declare class ThreadEndedError extends MaidanError {}
/** 410 `gone`: the thread was deleted. */
export declare class GoneError extends MaidanError {}
/** A problem `type` this client does not know, or a body that is not a problem. */
export declare class UnknownProblemError extends MaidanError {}
/** A 2xx answer this client cannot read: cut short, not JSON, or missing a claim's id and lease. */
export declare class UnreadableResponseError extends MaidanError {}

/** Problem `type` URI → error class. */
export declare const PROBLEM_TYPES: Readonly<Record<string, typeof MaidanError>>;
/** The error for a failed response: the subclass its problem `type` names. */
export declare function problemError(status: number, body: unknown): MaidanError;

// Response models, from the server's OpenAPI schemas. Timestamps are RFC 3339
// strings. A string enum lists the values the server sends today and still
// accepts others, so a new value does not break a caller. Objects may carry
// members added after this client was published.

export type ThreadState = "open" | "in_review" | "closed" | "archived" | (string & {});
export type MemberKind = "human" | "agent" | (string & {});
export type ArtifactKind =
  | "screenshot"
  | "recording"
  | "transcript"
  | "code_dump"
  | "attachment"
  | "context_snapshot"
  | (string & {});
export type ImportMode = "new" | "restore" | (string & {});
export type RefSide = "thread" | "message" | (string & {});
export type ReviewDecision = "approve" | "request_changes" | (string & {});

export interface Workspace {
  id: WorkspaceId;
  name: string;
  created_at: string;
  updated_at: string;
  tombstoned_at?: string | null;
}

export interface ImportResult {
  workspace_id: WorkspaceId;
  mode: ImportMode;
}

export interface Member {
  id: MemberId;
  workspace_id: WorkspaceId;
  handle: string;
  kind: MemberKind;
  display_name?: string | null;
  created_at: string;
  updated_at: string;
  tombstoned_at?: string | null;
}

export interface TokenQuota {
  capability: string;
  max_per_window: number;
  window_secs: number;
}

/** A mint's answer. `secret` is returned here once and never again. */
export interface MintedToken {
  id: string;
  secret: string;
  workspace_id: WorkspaceId;
  member_id: MemberId;
  capabilities: string[];
  expires_at?: string | null;
  quotas: TokenQuota[];
}

/** An agent member and its `maidan.agent.worker` token. `token.secret` is returned here once. */
export interface CreatedAgent {
  member: Member;
  token: MintedToken;
}

/** Token metadata; never carries the secret. */
export interface TokenSummary {
  id: string;
  workspace_id: WorkspaceId;
  member_id: MemberId;
  label?: string | null;
  capabilities: string[];
  created_at: string;
  expires_at?: string | null;
  revoked_at?: string | null;
}

export interface Channel {
  id: ChannelId;
  workspace_id: WorkspaceId;
  name: string;
  private: boolean;
  topic?: string | null;
  created_at: string;
  updated_at: string;
  tombstoned_at?: string | null;
}

export interface Thread {
  id: ThreadId;
  channel_id: ChannelId;
  parent_thread_id?: ThreadId | null;
  title?: string | null;
  state: ThreadState;
  assignee_id?: MemberId | null;
  owner_id?: MemberId | null;
  /** The member that created it; that member may cancel it. */
  created_by?: MemberId | null;
  assignment_expires_at?: string | null;
  /** The fencing token {@link Client.renewClaim} takes. */
  claim_lease_id?: string | null;
  work_started_at?: string | null;
  created_at: string;
  updated_at: string;
  tombstoned_at?: string | null;
  description?: string | null;
  /** The status its agent declared, when it declared one. */
  status?: unknown;
  /** What it is blocked on, when it is. */
  block?: unknown;
  /** Closed or archived with no approval standing on it. */
  closed_without_review?: boolean;
  /** Its task attributes, on the reads that report them. */
  attributes?: TaskAttributes;
  /** Checks on each tracked pull request (a single-thread read; empty on lists). */
  ci?: PullCi[];
  /** Why an open thread is kept off the queue (a single-thread read and the create answer). */
  withheld?: ThreadWithheld | null;
  /** Change notices on it, newest first (a single-thread read). */
  notices?: unknown[];
  /** On a plan parent, how far its children have got. */
  plan_state?: unknown;
  /** When the holder of a live lease last showed progress. */
  last_progress_at?: string | null;
  stalled?: boolean;
  /** A wait on a person, when there is one. */
  human_wait?: unknown;
  /** Where the work stands, as the last holder that wrote a checkpoint left it (a single-thread read, a claim answer and the context pack). */
  checkpoint?: ClaimCheckpoint | null;
}

/** Where the work on a task stands, in its last writer's own words. */
export interface ClaimCheckpoint {
  done?: string | null;
  remaining?: string | null;
  next_step?: string | null;
  /** The branch the work so far is pushed to. */
  branch?: string | null;
  /** The last commit pushed, as a full SHA. */
  head_sha?: string | null;
  written_by: MemberId;
  written_at: string;
  /** Whether the claim it was written under holds the task now. */
  current_claim: boolean;
  /** How far to trust it: nothing has checked these words. */
  provenance: string;
}

/** A task's attributes: what kind of work it is and who it is routed to. */
export interface TaskAttributes {
  kind: "change" | "plan" | "review";
  engine?: "unattended" | "session" | "human";
  threat_model: boolean;
  size?: "S" | "M" | "L";
  /** How a reviewer verifies the task. */
  acceptance?: string;
  /** The Linear issue it is for, such as `ENG-123`. */
  linear_issue?: string;
  /** The change's review tier; unset counts as B. */
  tier?: "A" | "B";
  /** The service lane it may run in; unset runs at standard rates. */
  lane?: "batch" | "flex";
  /** A label on a review child the server spawned; nothing routes on it. Server-set. */
  review_family?: string;
  /** The provider family that wrote the change a review task reviews; kept once set. */
  author_family?: string | null;
  /** The repository the task changes, as `owner/name`. */
  repo?: string | null;
  /** The member `claim_next` hands the task to first, until `prefer_until`. */
  preferred_claimant?: MemberId | null;
  /** When the preferred claimant's turn ends (RFC 3339); at most an hour after it is set. */
  prefer_until?: string | null;
}

/** A content-addressed pin (`maidan:event/{id}` + its hash). */
export interface StrongRef {
  uri: string;
  content_hash: string;
}

/** A claim: the thread's fields at the top level, plus the pin. */
export interface ClaimedThread extends Thread {
  pin: StrongRef;
}

/** What `releaseOwnClaims` gave back to the queue, in thread id order. */
export interface ReleasedClaims {
  released: ThreadId[];
}

export interface ThreadResult {
  thread_id: ThreadId;
  /** The producer's JSON, as it was set. */
  result: unknown;
  produced_by: MemberId;
  produced_at: string;
  /**
   * On `getResult`: one word for every `deliver_to` target together
   * (`failed`, `pending`, `delivered`, `skipped` or `not_routable`).
   */
  delivery_state?: string;
  /** On `getResult`: each target's delivery row. */
  deliveries?: ResultDelivery[];
}

/** One `deliver_to` target's delivery of a result. */
export interface ResultDelivery {
  id: string;
  thread_id: ThreadId;
  surface: string;
  selector: string;
  status: string;
  armed_revision: string;
  delivered_revision?: string | null;
  attempts: number;
  last_error?: string | null;
  external_ref?: string | null;
  head_sha?: string | null;
  pr_number?: number | null;
  pr_url?: string | null;
  delivery_warnings?: unknown[];
  created_at: string;
  updated_at: string;
}

/** A structured message block, discriminated by `type`. */
export type ContentBlock =
  | { type: "text"; text: string }
  | { type: "code"; code: string; language?: string | null }
  | { type: "tool_use"; id: string; name: string; input: unknown }
  | { type: "tool_result"; tool_use_id: string; content: string; is_error?: boolean }
  | { type: "resource_link"; uri: string; mime_type?: string | null; title?: string | null }
  | { type: string & {}; [member: string]: unknown };

export interface Message {
  id: string;
  thread_id: ThreadId;
  author_id: MemberId;
  body: string;
  content?: ContentBlock[] | null;
  metadata?: unknown;
  posted_at: string;
  edited_at?: string | null;
  tombstoned_at?: string | null;
}

export interface Artifact {
  id: string;
  sha256: Sha256;
  size_bytes: number;
  kind: ArtifactKind;
  mime_type?: string | null;
  uploaded_by?: MemberId | null;
  created_at: string;
  tombstoned_at?: string | null;
}

export interface MessageEditView {
  id: number;
  message_id: string;
  editor_id: MemberId;
  edited_at: string;
  /** Present only with `include_edits=true`. */
  body_before?: string | null;
  body_after?: string | null;
}

export interface Reference {
  id: string;
  src_kind: RefSide;
  src_id: string;
  dst_kind: RefSide;
  dst_id: string;
  relation: string;
  created_at: string;
}

export interface ThreadTransition {
  id: string;
  thread_id: ThreadId;
  from_state: ThreadState;
  to_state: ThreadState;
  actor_id: MemberId;
  occurred_at: string;
}

export interface ThreadBrief {
  title?: string | null;
  parent_thread_id?: ThreadId | null;
  owner_id?: MemberId | null;
  required_skills?: string[];
  /** Its task attributes. Absent from an as-of pack. */
  attributes?: TaskAttributes | null;
  created_at: string;
}

export interface AcceptedDecision {
  thread_id: ThreadId;
  state: ThreadState;
  title?: string | null;
  produced_by: MemberId;
  produced_at: string;
  result_kind?: string | null;
  status?: string | null;
  summary?: string | null;
}

export interface ThreadReview {
  thread_id: ThreadId;
  reviewer_id: MemberId;
  actor_id?: MemberId | null;
  decision: ReviewDecision;
  note?: string | null;
  dismissed_at?: string | null;
  /** Root of the review packet an approval was given against. */
  evidence_root?: string | null;
  /** Full head SHA of the change the verdict was given against. */
  head_sha?: string | null;
  created_at: string;
  updated_at: string;
}

/** The evidence a reviewer is shown. An approval names its `evidence_root`. */
export interface ReviewPacket {
  id: string;
  thread_id: ThreadId;
  requested_by: MemberId;
  thread_version: number;
  /** The evidence manifest (result hash, artifacts, attestation tiers), as sent. */
  manifest: Record<string, unknown>;
  evidence_root: string;
  /** True when nothing in the packet was checked by the server. */
  self_reported_only: boolean;
  created_at: string;
}

export interface ReviewStatus {
  required_count: number;
  approvals: number;
  approvals_met: boolean;
  send_backs: number;
  max_rounds: number;
}

export type ApprovalGateState = "pending" | "accepted" | "declined" | "cancelled" | (string & {});

export interface ApprovalGate {
  id: string;
  workspace_id: WorkspaceId;
  thread_id: ThreadId | null;
  requested_by: MemberId;
  prompt: string;
  schema: unknown;
  state: ApprovalGateState;
  content: unknown;
  resolved_by: MemberId | null;
  requested_actor_id?: MemberId | null;
  resolved_actor_id?: MemberId | null;
  created_at: string;
  resolved_at: string | null;
  /** `low`, `medium` or `high`. */
  risk?: string;
  decided_via?: unknown;
  /** `request`, `review_round_cap` or `failed_claims`. */
  kind?: string;
}

/** A model's accept waiting on a person's confirmation. */
export interface ModelRequest {
  member_id: MemberId;
  client_name?: string | null;
  client_version?: string | null;
  client_id?: string | null;
  client_source?: string | null;
  expires_at: string;
}

/** A pending gate with the `request_state` its answer must echo. */
export interface ApprovalGateView {
  gate: ApprovalGate;
  request_state: string;
  model_request?: ModelRequest | null;
}

export type FootprintMode = "exclusive" | "shared" | (string & {});
export type FootprintKind = "path" | "glob" | "crate" | "lane" | "branch" | "slot" | (string & {});

export interface FootprintItem {
  kind: FootprintKind;
  value: string;
}

/** What a thread will touch; claim-next reads it before handing the thread out. */
export interface Footprint {
  repo: string;
  mode: FootprintMode;
  items: FootprintItem[];
}

export interface DelegationGrant {
  id: string;
  workspace_id: WorkspaceId;
  subject_id: MemberId;
  delegate_id: MemberId;
  capabilities: string[];
  purpose: string;
  authorized_by: MemberId;
  expires_at: string;
  revoked_at: string | null;
  created_at: string;
}

/** A grant exchanged for a token. `token.secret` is returned here once. */
export interface DelegatedToken {
  grant_id: string;
  delegate_id: MemberId;
  token: MintedToken;
}

export interface GlossaryTerm {
  id: string;
  workspace_id: WorkspaceId;
  term: string;
  definition: string;
  aliases: string[];
  created_by: MemberId;
  created_at: string;
  updated_at: string;
}

export interface PackElision {
  elided_message_count: number;
  elided_token_estimate: number;
  first_elided_id: string;
  last_elided_id: string;
  summary: string;
}

export interface ParentGrounding {
  thread_id: ThreadId;
  state: ThreadState;
  title?: string | null;
  opening_message?: Message | null;
  latest_result?: unknown;
}

/** GET /threads/{id}/context: one canonical pack. Stable fields, then the tail. */
export interface ThreadContext {
  workspace_id: WorkspaceId;
  channel_id: ChannelId;
  thread_id: ThreadId;
  thread: ThreadBrief;
  messages: Message[];
  message_edits: MessageEditView[];
  references: Reference[];
  artifacts: Artifact[];
  transitions: ThreadTransition[];
  state: ThreadState;
  updated_at: string;
  prefix_sha256: string;
  prefix_bytes: number;
  glossary?: GlossaryTerm[];
  accepted_decisions?: AcceptedDecision[];
  change_requests?: ThreadReview[];
  assignee_id?: MemberId | null;
  assignment_expires_at?: string | null;
  claim_lease_id?: string | null;
  work_started_at?: string | null;
  elision?: PackElision | null;
  parent_grounding?: ParentGrounding | null;
  as_of?: number | null;
  next_message_cursor?: string | null;
  /** What the last holder that wrote a checkpoint left for the next one. */
  checkpoint?: ClaimCheckpoint | null;
}

/** A row of GET /workspaces/{id}/events. `payload` is the event, shaped by `kind`. */
export interface StoredEvent {
  $type: string;
  id: number;
  lsn: number;
  kind: string;
  workspace_id?: WorkspaceId | null;
  channel_id?: ChannelId | null;
  thread_id?: ThreadId | null;
  payload: unknown;
  occurred_at: string;
  prev_hash: string;
  content_hash: string;
  content_key?: string;
  traceparent?: string | null;
  tracestate?: string | null;
}

/** Projector shape for {@link Client.follow}. */
export interface FollowSpec {
  workspaceId: string;
  channelId?: string;
  threadId?: string;
  types?: string[];
  consumerId?: string;
  afterId?: number;
  /** Backfill page size: default 100, at most {@link MAX_PAGE_SIZE}. */
  pageLimit?: number;
}

/** A subscription handle. */
export interface Subscription {
  close(): void;
}

/** An event frame from the bus (unknown `kind`s are still delivered). */
export interface EventFrame {
  kind: string;
  log_id?: number;
  workspace_id?: string;
  channel_id?: string;
  thread_id?: string;
  member_id?: string;
  [key: string]: unknown;
}

/** The channel's boot prefix, byte for byte as served, and its sha256 (hex). */
export interface BootPrefix {
  text: string;
  sha256: string;
}

/** Where a value goes in a provider or gateway request. */
export interface RequestFields {
  body?: Record<string, unknown>;
  headers?: Record<string, string>;
}

/** A cache or gateway helper given an input it cannot place. */
export class CacheError extends Error {}

/** Hash the served boot bytes; `client.channels.boot(cid)` calls this. */
export function bootPrefix(bytes: Uint8Array | string): Promise<BootPrefix>;

/**
 * Place the boot prefix as the first, cached part of a request: a breakpoint
 * for Anthropic, Bedrock Converse (both take `ttl`) and OpenAI Responses, and
 * first position for the providers that cache a matching prefix on their own.
 */
export function cachedPrefix(
  provider:
    | "anthropic"
    | "bedrock-converse"
    | "openai-responses"
    | "openai-chat"
    | "gemini"
    | "deepseek"
    | "mistral"
    | "xai"
    | "vllm",
  text: string,
  options?: { ttl?: "5m" | "1h" },
): unknown;

/** One key per shared-prefix group, never the same in two workspaces. */
export function cacheKey(workspaceId: WorkspaceId, group: string): Promise<string>;

/** Where the key goes; `{}` for a provider that takes none. */
export function cacheKeyFields(
  provider:
    | "openai-responses"
    | "openai-chat"
    | "mistral"
    | "xai-responses"
    | "xai-chat"
    | "deepseek"
    | "deepseek-anthropic"
    | "vllm"
    | "anthropic"
    | "bedrock-converse"
    | "gemini",
  key: string,
): RequestFields;

/** The thread id as the gateway's session id, so gateway spend joins the thread. */
export function gatewaySession(
  gateway: "openrouter" | "helicone" | "litellm" | "tensorzero" | "tensorzero-native",
  threadId: ThreadId,
  options?: { path?: string; name?: string },
): RequestFields;

/**
 * Affinity headers for a self-hosted KV-aware router. Every router, Dynamo
 * included, gets the parent's thread as its one key when there is one; AIBrix also gets `routing-strategy: session-affinity`.
 * A key over 128 bytes (SGLang) or 256 bytes (AIBrix) throws.
 */
export function routingHints(
  router: "dynamo" | "llm-d" | "aibrix" | "sglang",
  threadId: ThreadId,
  options?: { parentThreadId?: ThreadId },
): RequestFields;

/** The shortest salt key `cacheSalt` accepts, in bytes. */
export const MIN_SALT_KEY_BYTES: 32;

/**
 * vLLM's `cache_salt` for one workspace: HMAC-SHA256 under a server-side key
 * of at least 32 bytes, unpadded base64url. Set it from a trusted server-side
 * component; it is a cache partition, not an auth token.
 */
export function cacheSalt(workspaceId: WorkspaceId, saltKey: string | Uint8Array): Promise<RequestFields>;

export declare class Client {
  baseUrl: string;
  token: string;
  /** `{baseUrl}/mcp/streamable` — a string only, no MCP dependency. */
  mcpUrl: string;
  /** Last seen `Maidan-Room-LSN` (event-log high-water). Not a WAL token. */
  lastRoomLsn?: number;
  maxRetries: number;

  constructor(baseUrl?: string, token?: string, options?: ClientOptions);

  workspaces: {
    get(id: WorkspaceId): Promise<Workspace>;
    /** Admin-only (`token:admin`). `bundle` is a signed `maidan.workspace.export/1` envelope. */
    import(bundle: unknown, mode?: "new" | "restore"): Promise<ImportResult>;
    /** GET /workspaces/{id}/events — projector-shaped HTTP backfill. */
    events(id: WorkspaceId, query?: Record<string, string | number>): Promise<StoredEvent[]>;
    /** Every event after `query.after_id`, fetching `query.limit` (default 100, at most {@link MAX_PAGE_SIZE}) per page. */
    eventsAll(id: WorkspaceId, query?: Record<string, string | number>): AsyncGenerator<StoredEvent>;
  };
  agents: {
    /** POST /workspaces/{wid}/agents — needs `token:admin`. */
    create(wid: WorkspaceId, handle: string, displayName?: string): Promise<CreatedAgent>;
  };
  members: {
    list(wid: WorkspaceId): Promise<Member[]>;
  };

  tokens: {
    mint(
      wid: WorkspaceId,
      mid: MemberId,
      capabilities?: string[],
      opts?: { label?: string; capabilitySet?: string; expiresAt?: string },
    ): Promise<MintedToken>;
    list(wid: WorkspaceId, mid: MemberId): Promise<TokenSummary[]>;
    /** Exchange a delegation grant for a token, with the delegate's own token. */
    delegate(
      grantId: string,
      capabilities?: string[],
      opts?: { expiresAt?: string; label?: string },
    ): Promise<DelegatedToken>;
    /** A weaker token derived from the caller's. */
    attenuate(capabilities: string[], opts?: { expiresAt?: string; label?: string }): Promise<MintedToken>;
  };

  /** Delegation grants. Needs `token:admin`. */
  delegationGrants: {
    create(
      wid: WorkspaceId,
      subjectId: MemberId,
      delegateId: MemberId,
      capabilities: string[],
      purpose: string,
      expiresAt: string,
    ): Promise<DelegationGrant>;
    revoke(wid: WorkspaceId, grantId: string): Promise<DelegationGrant>;
  };

  /** Reviews. Nobody counts as their own reviewer. */
  reviews: {
    packet(tid: ThreadId): Promise<ReviewPacket>;
    /** Designate a member of the thread's workspace as a reviewer. */
    request(tid: ThreadId, memberId: MemberId): Promise<void>;
    /** `approve` needs `evidenceRoot` (from `packet`); `request_changes` needs `note`. */
    submit(
      tid: ThreadId,
      decision: ReviewDecision,
      opts?: { note?: string; evidenceRoot?: string; headSha?: string },
    ): Promise<ThreadReview>;
    list(tid: ThreadId): Promise<ThreadReview[]>;
    status(tid: ThreadId): Promise<ReviewStatus>;
  };

  /** Approval gates: open one, read it back, list the pending ones, answer one. */
  approvalGates: {
    /** Open a gate for a person to answer (`message:post`). 201 with the pending gate. */
    request(
      wid: WorkspaceId,
      prompt: string,
      opts?: { schema?: unknown; threadId?: ThreadId; risk?: "low" | "medium" | "high" },
    ): Promise<ApprovalGate>;
    /** One gate by id. A gate the caller cannot read is a 404, the same as no gate. */
    get(gateId: string): Promise<ApprovalGate>;
    list(wid: WorkspaceId): Promise<ApprovalGateView[]>;
    answer(
      gateId: string,
      requestState: string,
      action: "accept" | "decline" | "cancel",
      opts?: { content?: unknown },
    ): Promise<ApprovalGate>;
  };

  channels: {
    /** The channel's boot prefix, byte for byte as served, with its sha256. */
    boot(cid: ChannelId): Promise<BootPrefix>;
    list(wid: WorkspaceId): Promise<Channel[]>;
    create(wid: WorkspaceId, name: string, priv?: boolean): Promise<Channel>;
  };
  threads: {
    /** GET /channels/{cid}/threads — one page (`limit`, `cursor` = last thread id). */
    list(cid: ChannelId, query?: { limit?: number; cursor?: ThreadId }): Promise<Thread[]>;
    /** Every live thread in the channel, `pageSize` (default 100, at most {@link MAX_PAGE_SIZE}) per request. */
    listAll(cid: ChannelId, opts?: { pageSize?: number }): AsyncGenerator<Thread>;
    create(cid: ChannelId, title: string): Promise<Thread>;
    get(id: ThreadId): Promise<Thread>;
    context(id: ThreadId, query?: Record<string, string | number | boolean>): Promise<ThreadContext>;
    /** `body.action`: `start_review`, `close` or `archive`. */
    transition(id: ThreadId, body: { action: string }): Promise<Thread>;
    /** Write the result under your live claim: pass the claim's `claim_lease_id`. */
    setResult(id: ThreadId, result: unknown, claimLeaseId: string): Promise<ThreadResult>;
    getResult(id: ThreadId): Promise<ThreadResult>;
    /** Declare what the thread will touch; null when the server stored none. */
    setFootprint(id: ThreadId, footprint: Footprint): Promise<Footprint | null>;
    getFootprint(id: ThreadId): Promise<Footprint>;
  };
  messages: {
    list(tid: ThreadId, query?: Record<string, string | number>): Promise<Message[]>;
    post(tid: ThreadId, body: string): Promise<Message>;
  };
  artifacts: {
    upload(bytes: Uint8Array | ArrayBuffer | string, kind: ArtifactKind): Promise<Artifact>;
    get(sha: Sha256): Promise<Uint8Array>;
    meta(sha: Sha256): Promise<Artifact>;
  };

  /** Hero: readiness/skill/lease-aware claim of the next thread in a channel. */
  claimNextThread(cid: ChannelId, body?: { lease_secs?: number }): Promise<ClaimedThread | null>;
  /** Holder-only lease heartbeat. */
  renewClaim(
    id: ThreadId,
    claimLeaseId: string,
    leaseSecs?: number,
  ): Promise<Thread>;
  /**
   * Release every live claim this token's member holds in the workspace, for a
   * waiter that restarted and lost its fencing tokens. Call it once before the
   * first claim, never while another live process shares the token.
   */
  releaseOwnClaims(workspaceId: WorkspaceId, note?: string): Promise<ReleasedClaims>;

  subscribe(
    filter: Record<string, unknown>,
    onEvent: (event: EventFrame) => void,
    onError?: (err: unknown) => void,
    opts?: { afterId?: number; consumerId?: string },
  ): Promise<Subscription>;

  /** HTTP backfill then WS cutover. A pruned cursor throws {@link CursorTooOldError}. */
  follow(
    spec: FollowSpec,
    onEvent: (event: EventFrame) => void,
    onError?: (err: unknown) => void,
  ): Promise<Subscription>;

  /** Wait helpers wrap `subscribe`; resolve with the event or null on timeout. */
  waitForResult(threadId: ThreadId, workspaceId: WorkspaceId, timeoutMs?: number): Promise<EventFrame | null>;
  waitForMention(memberId: MemberId, workspaceId: WorkspaceId, timeoutMs?: number): Promise<EventFrame | null>;
  waitForReady(workspaceId: WorkspaceId, channelId?: ChannelId, timeoutMs?: number): Promise<EventFrame | null>;
  /** The next `approval_requested` event in the workspace. */
  waitForApprovalRequest(workspaceId: WorkspaceId, timeoutMs?: number): Promise<EventFrame | null>;
  /** The `approval_resolved` event for one gate. Only an answer given after the wait starts is heard. */
  waitForApprovalDecision(gateId: string, workspaceId: WorkspaceId, timeoutMs?: number): Promise<EventFrame | null>;
}

/** The ledger's token tiers. `input` is uncached input on every provider. */
export interface TokenUsage {
  input: number;
  output: number;
  cache_read: number;
  cache_write_5m: number;
  cache_write_1h: number;
}

/** Micro-USD per million tokens, one rate per tier, snapshotted per report. */
export interface PriceSnapshot {
  input_usd_micros_per_million: number;
  output_usd_micros_per_million: number;
  cache_read_usd_micros_per_million: number;
  cache_write_5m_usd_micros_per_million: number;
  cache_write_1h_usd_micros_per_million: number;
}

/** What a normalizer can tell from the response; the rest is the caller's. */
export interface UsageEvidence {
  provider: string;
  service_tier?: string;
  cache_miss_reason?: string;
  /** Set when the call went through a provider's batch API. */
  batch?: boolean;
  /** Standard-tier rates for a call in a cheaper lane (batch or flex). */
  standard_price?: PriceSnapshot;
}

/** The economic part of a `report_usage` body. */
export interface NormalizedUsage {
  model: string;
  tokens: TokenUsage;
  evidence: UsageEvidence;
}

export type UsageProvider =
  | "anthropic"
  | "bedrock-converse"
  | "openai-responses"
  | "openai-chat"
  | "gemini"
  | "deepseek"
  | "mistral"
  | "xai"
  | "vllm";

/** A usage object that cannot be read into the ledger's shape. */
export class UsageError extends Error {}

export const USAGE_PROVIDERS: readonly UsageProvider[];

/**
 * Turn one provider response into the ledger's tokens. `model` names the model
 * when the response does not (Bedrock Converse); `provider` overrides the
 * evidence provider name.
 */
export function normalizeUsage(
  provider: UsageProvider,
  response: Record<string, unknown>,
  options?: {
    model?: string;
    provider?: string;
    /** The call went through a provider's batch API. */
    batch?: boolean;
    /**
     * Standard-tier rates, sent so the ledger can report what a cheaper lane
     * saved. Refused unless `batch` is set or the response's service tier is
     * `batch` or `flex`. `standard_price` is accepted as an alias.
     */
    standardPrice?: PriceSnapshot;
    standard_price?: PriceSnapshot;
  },
): NormalizedUsage;

/** `ceil(sum(tokens x rate) / 1_000_000)`, as the ledger checks it. */
export function usdMicros(tokens: TokenUsage, priceSnapshot: PriceSnapshot): number;

export default Client;

/** Where the checks on a tracked pull request stand, as the change sweep last read them. */
export interface PullCi {
  /** Lowercase `owner/name`. */
  repo: string;
  pull_number: number;
  head_sha: string;
  status: "pending" | "success" | "failure" | "unreadable";
  failing_jobs?: string[];
  gate_reasons?: string[];
  log_tail?: string | null;
  merge_queue?: MergeQueue | null;
  merge_state?: string | null;
  missing_checks?: string[];
  unresolved_thread_links?: ReviewThreadLink[];
  unresolved_threads?: number;
  updated_at: string;
}

/** Where a pull request stands with its base branch's merge queue. */
export interface MergeQueue {
  state: "ready_to_merge" | "queued" | "dequeued" | "landed";
  reason?: string | null;
}

/** An unresolved review thread on a pull request. */
export interface ReviewThreadLink {
  url: string;
  author?: string | null;
}

/** Why a thread is withheld from claims. */
export interface ThreadWithheld {
  /** `duplicate_of`: a live duplicate of another task. */
  reason: string;
  /** The original task, when the caller may read it. */
  thread?: ThreadId | null;
}
