"""Response models, from the server's OpenAPI schemas.

Each model is a dataclass built by :meth:`Model.from_dict`. Members the model
does not declare (added to the server after this client was published) are kept
in ``extra`` instead of failing the response. Timestamps are RFC 3339 strings.
A string enum field (``Thread.state``, ``Member.kind``, …) is a plain ``str``:
the values the server sends today are listed on the field, and a new value is
passed through rather than rejected.
"""

from __future__ import annotations

import dataclasses
import sys
import types
import typing
from dataclasses import dataclass, field
from typing import Any, Dict, List, Optional, Type, TypeVar

T = TypeVar("T", bound="Model")

# Wire names that are not Python identifiers.
_WIRE_NAMES = {"$type": "type"}


@dataclass(kw_only=True)
class Model:
    #: Members the server sent that this model does not declare.
    extra: Dict[str, Any] = field(default_factory=dict, repr=False, compare=False)

    @classmethod
    def from_dict(cls: Type[T], data: Any) -> T:
        if not isinstance(data, dict):
            raise ValueError(f"{cls.__name__}: expected a JSON object, got {type(data).__name__}")
        hints = _hints(cls)
        known = {f.name for f in dataclasses.fields(cls) if f.name != "extra"}
        kwargs: Dict[str, Any] = {}
        extra: Dict[str, Any] = {}
        for key, value in data.items():
            name = _WIRE_NAMES.get(key, key)
            if name in known:
                kwargs[name] = _convert(hints[name], value)
            else:
                extra[key] = value
        try:
            return cls(**kwargs, extra=extra)
        except TypeError as exc:
            raise ValueError(f"{cls.__name__}: {exc}") from None


_HINTS: Dict[type, Dict[str, Any]] = {}


def _hints(cls: type) -> Dict[str, Any]:
    if cls not in _HINTS:
        _HINTS[cls] = typing.get_type_hints(cls, vars(sys.modules[__name__]))
    return _HINTS[cls]


def _convert(hint: Any, value: Any) -> Any:
    if value is None:
        return None
    origin = typing.get_origin(hint)
    if origin in (typing.Union, types.UnionType):
        inner = [a for a in typing.get_args(hint) if a is not type(None)]
        return _convert(inner[0], value) if len(inner) == 1 else value
    if origin in (list, List) and isinstance(value, list):
        (item,) = typing.get_args(hint)
        return [_convert(item, v) for v in value]
    if isinstance(hint, type) and issubclass(hint, Model):
        return hint.from_dict(value)
    return value


def from_list(cls: Type[T], data: Any) -> List[T]:
    if not isinstance(data, list):
        raise ValueError(f"{cls.__name__}[]: expected a JSON array, got {type(data).__name__}")
    return [cls.from_dict(row) for row in data]


@dataclass(kw_only=True)
class Workspace(Model):
    id: str
    name: str
    created_at: str
    updated_at: str
    tombstoned_at: Optional[str] = None


@dataclass(kw_only=True)
class ImportResult(Model):
    workspace_id: str
    #: ``new`` or ``restore``.
    mode: str


@dataclass(kw_only=True)
class Member(Model):
    id: str
    workspace_id: str
    handle: str
    #: ``human`` or ``agent``.
    kind: str
    created_at: str
    updated_at: str
    display_name: Optional[str] = None
    tombstoned_at: Optional[str] = None


@dataclass(kw_only=True)
class TokenQuota(Model):
    capability: str
    max_per_window: int
    window_secs: int


@dataclass(kw_only=True)
class MintedToken(Model):
    """A mint's answer. ``secret`` is returned here once and never again."""

    id: str
    secret: str
    workspace_id: str
    member_id: str
    capabilities: List[str]
    quotas: List[TokenQuota]
    expires_at: Optional[str] = None


@dataclass(kw_only=True)
class CreatedAgent(Model):
    """An agent member and its ``maidan.agent.worker`` token. ``token.secret``
    is returned here once and never again."""

    member: Member
    token: MintedToken


@dataclass(kw_only=True)
class TokenSummary(Model):
    """Token metadata; never carries the secret."""

    id: str
    workspace_id: str
    member_id: str
    capabilities: List[str]
    created_at: str
    label: Optional[str] = None
    expires_at: Optional[str] = None
    revoked_at: Optional[str] = None


@dataclass(kw_only=True)
class Channel(Model):
    id: str
    workspace_id: str
    name: str
    private: bool
    created_at: str
    updated_at: str
    topic: Optional[str] = None
    tombstoned_at: Optional[str] = None


@dataclass(kw_only=True)
class ReviewThreadLink(Model):
    """An unresolved review thread on a pull request."""

    url: str
    author: Optional[str] = None


@dataclass(kw_only=True)
class MergeQueue(Model):
    """Where a pull request stands with its base branch's merge queue."""

    #: ``ready_to_merge``, ``queued``, ``dequeued`` or ``landed``.
    state: str
    reason: Optional[str] = None


@dataclass(kw_only=True)
class PullCi(Model):
    """Where the checks on a tracked pull request stand."""

    repo: str
    pull_number: int
    head_sha: str
    #: ``pending``, ``success``, ``failure`` or ``unreadable``.
    status: str
    updated_at: str
    failing_jobs: List[str] = field(default_factory=list)
    gate_reasons: List[str] = field(default_factory=list)
    log_tail: Optional[str] = None
    merge_queue: Optional[MergeQueue] = None
    merge_state: Optional[str] = None
    missing_checks: List[str] = field(default_factory=list)
    unresolved_thread_links: List[ReviewThreadLink] = field(default_factory=list)
    unresolved_threads: Optional[int] = None


@dataclass(kw_only=True)
class ThreadWithheld(Model):
    """Why a thread is withheld from claims."""

    #: ``duplicate_of``: a live duplicate of another task.
    reason: str
    #: The original task, when the caller may read it.
    thread: Optional[str] = None


@dataclass(kw_only=True)
class ClaimCheckpoint(Model):
    """Where the work on a task stands, in its last writer's own words."""

    written_by: str
    written_at: str
    #: Whether the claim it was written under holds the task now.
    current_claim: bool
    #: How far to trust it: nothing has checked these words.
    provenance: str
    done: Optional[str] = None
    remaining: Optional[str] = None
    next_step: Optional[str] = None
    #: The branch the work so far is pushed to.
    branch: Optional[str] = None
    #: The last commit pushed, as a full SHA.
    head_sha: Optional[str] = None


@dataclass(kw_only=True)
class TaskAttributes(Model):
    """What kind of work a task is and who it is routed to."""

    #: ``change``, ``plan`` or ``review``.
    kind: str
    threat_model: bool
    #: ``unattended``, ``session`` or ``human``.
    engine: Optional[str] = None
    #: ``S``, ``M`` or ``L``.
    size: Optional[str] = None
    #: How a reviewer verifies the task.
    acceptance: Optional[str] = None
    #: The Linear issue it is for, such as ``ENG-123``.
    linear_issue: Optional[str] = None
    #: The change's review tier, ``A`` or ``B``; unset counts as B.
    tier: Optional[str] = None
    #: The service lane it may run in, ``batch`` or ``flex``; unset runs at standard rates.
    lane: Optional[str] = None
    #: A label on a review child the server spawned; nothing routes on it. Server-set.
    review_family: Optional[str] = None
    #: The provider family that wrote the change a review task reviews.
    author_family: Optional[str] = None
    #: The repository the task changes, as ``owner/name``.
    repo: Optional[str] = None
    #: The member ``claim_next`` hands the task to first, until ``prefer_until``.
    preferred_claimant: Optional[str] = None
    #: When the preferred claimant's turn ends (RFC 3339); at most an hour after it is set.
    prefer_until: Optional[str] = None


@dataclass(kw_only=True)
class Thread(Model):
    id: str
    channel_id: str
    #: ``open``, ``in_review``, ``closed`` or ``archived``.
    state: str
    created_at: str
    updated_at: str
    parent_thread_id: Optional[str] = None
    title: Optional[str] = None
    assignee_id: Optional[str] = None
    owner_id: Optional[str] = None
    #: The member that created it; that member may cancel it.
    created_by: Optional[str] = None
    assignment_expires_at: Optional[str] = None
    #: The fencing token :meth:`Client.renew_claim` takes.
    claim_lease_id: Optional[str] = None
    work_started_at: Optional[str] = None
    tombstoned_at: Optional[str] = None
    description: Optional[str] = None
    #: The status its agent declared, when it declared one.
    status: Optional[Dict[str, Any]] = None
    #: What it is blocked on, when it is.
    block: Optional[Dict[str, Any]] = None
    #: Closed or archived with no approval standing on it.
    closed_without_review: Optional[bool] = None
    #: Its task attributes, on the reads that report them.
    attributes: Optional[TaskAttributes] = None
    #: Checks on each tracked pull request (a single-thread read).
    ci: List[PullCi] = field(default_factory=list)
    #: Why an open thread is kept off the queue, when it is.
    withheld: Optional[ThreadWithheld] = None
    #: Change notices on it, newest first (a single-thread read).
    notices: Optional[List[Dict[str, Any]]] = None
    #: On a plan parent, how far its children have got.
    plan_state: Optional[Dict[str, Any]] = None
    #: When the holder of a live lease last showed progress.
    last_progress_at: Optional[str] = None
    stalled: Optional[bool] = None
    #: A wait on a person, when there is one.
    human_wait: Optional[Dict[str, Any]] = None
    #: Where the work stands, as the last holder that wrote a checkpoint left
    #: it (a single-thread read, a claim answer and the context pack).
    checkpoint: Optional[ClaimCheckpoint] = None


@dataclass(kw_only=True)
class StrongRef(Model):
    """A content-addressed pin (``maidan:event/{id}`` + its hash)."""

    uri: str
    content_hash: str


@dataclass(kw_only=True)
class ClaimedThread(Thread):
    """A claim: the thread's fields at the top level, plus the pin."""

    pin: StrongRef


@dataclass(kw_only=True)
class ReleasedClaims(Model):
    """What :meth:`Client.release_own_claims` gave back to the queue, in thread
    id order."""

    released: List[str]


@dataclass(kw_only=True)
class ResultDelivery(Model):
    """One ``deliver_to`` target's delivery of a result."""

    id: str
    thread_id: str
    surface: str
    selector: str
    status: str
    armed_revision: str
    attempts: int
    created_at: str
    updated_at: str
    delivered_revision: Optional[str] = None
    last_error: Optional[str] = None
    external_ref: Optional[str] = None
    head_sha: Optional[str] = None
    pr_number: Optional[int] = None
    pr_url: Optional[str] = None
    delivery_warnings: Optional[List[Any]] = None


@dataclass(kw_only=True)
class ThreadResult(Model):
    thread_id: str
    #: The producer's JSON, as it was set.
    result: Any
    produced_by: str
    produced_at: str
    #: On ``get_result``: one word for every ``deliver_to`` target together
    #: (``failed``, ``pending``, ``delivered``, ``skipped`` or ``not_routable``).
    delivery_state: Optional[str] = None
    #: On ``get_result``: each target's delivery row.
    deliveries: Optional[List[ResultDelivery]] = None


@dataclass(kw_only=True)
class Message(Model):
    id: str
    thread_id: str
    author_id: str
    body: str
    posted_at: str
    #: Structured blocks, each a dict discriminated by ``type`` (``text``,
    #: ``code``, ``tool_use``, ``tool_result``, ``resource_link``).
    content: Optional[List[Dict[str, Any]]] = None
    metadata: Any = None
    edited_at: Optional[str] = None
    tombstoned_at: Optional[str] = None


@dataclass(kw_only=True)
class Artifact(Model):
    id: str
    sha256: str
    size_bytes: int
    #: ``screenshot``, ``recording``, ``transcript``, ``code_dump``,
    #: ``attachment`` or ``context_snapshot``.
    kind: str
    created_at: str
    mime_type: Optional[str] = None
    uploaded_by: Optional[str] = None
    tombstoned_at: Optional[str] = None


@dataclass(kw_only=True)
class MessageEditView(Model):
    id: int
    message_id: str
    editor_id: str
    edited_at: str
    #: Present only with ``include_edits=true``.
    body_before: Optional[str] = None
    body_after: Optional[str] = None


@dataclass(kw_only=True)
class Reference(Model):
    id: str
    #: ``thread`` or ``message``.
    src_kind: str
    src_id: str
    dst_kind: str
    dst_id: str
    relation: str
    created_at: str


@dataclass(kw_only=True)
class ThreadTransition(Model):
    id: str
    thread_id: str
    from_state: str
    to_state: str
    actor_id: str
    occurred_at: str


@dataclass(kw_only=True)
class ThreadBrief(Model):
    """Stable thread fields. State and the lease are not here."""

    created_at: str
    title: Optional[str] = None
    parent_thread_id: Optional[str] = None
    owner_id: Optional[str] = None
    required_skills: List[str] = field(default_factory=list)
    #: Its task attributes. Absent from an as-of pack.
    attributes: Optional[TaskAttributes] = None


@dataclass(kw_only=True)
class AcceptedDecision(Model):
    thread_id: str
    state: str
    produced_by: str
    produced_at: str
    title: Optional[str] = None
    result_kind: Optional[str] = None
    status: Optional[str] = None
    summary: Optional[str] = None


@dataclass(kw_only=True)
class ThreadReview(Model):
    thread_id: str
    reviewer_id: str
    #: ``approve`` or ``request_changes``.
    decision: str
    created_at: str
    updated_at: str
    actor_id: Optional[str] = None
    note: Optional[str] = None
    dismissed_at: Optional[str] = None
    #: Root of the review packet an approval was given against.
    evidence_root: Optional[str] = None
    #: Full head SHA of the change the verdict was given against.
    head_sha: Optional[str] = None


@dataclass(kw_only=True)
class ReviewPacket(Model):
    """The evidence a reviewer is shown. An approval names its ``evidence_root``."""

    id: str
    thread_id: str
    requested_by: str
    thread_version: int
    #: The evidence manifest (result hash, artifacts, attestation tiers), as sent.
    manifest: Any
    evidence_root: str
    #: True when nothing in the packet was checked by the server.
    self_reported_only: bool
    created_at: str


@dataclass(kw_only=True)
class ReviewStatus(Model):
    required_count: int
    approvals: int
    approvals_met: bool
    send_backs: int
    max_rounds: int


@dataclass(kw_only=True)
class GlossaryTerm(Model):
    id: str
    workspace_id: str
    term: str
    definition: str
    aliases: List[str]
    created_by: str
    created_at: str
    updated_at: str


@dataclass(kw_only=True)
class PackElision(Model):
    elided_message_count: int
    elided_token_estimate: int
    first_elided_id: str
    last_elided_id: str
    summary: str


@dataclass(kw_only=True)
class ParentGrounding(Model):
    thread_id: str
    state: str
    title: Optional[str] = None
    opening_message: Optional[Message] = None
    latest_result: Any = None


@dataclass(kw_only=True)
class ThreadContext(Model):
    """``GET /threads/{id}/context``: the context pack a claimer reads."""

    workspace_id: str
    channel_id: str
    thread_id: str
    thread: ThreadBrief
    messages: List[Message]
    message_edits: List[MessageEditView]
    references: List[Reference]
    artifacts: List[Artifact]
    transitions: List[ThreadTransition]
    state: str
    updated_at: str
    prefix_sha256: str
    prefix_bytes: int
    glossary: List[GlossaryTerm] = field(default_factory=list)
    accepted_decisions: List[AcceptedDecision] = field(default_factory=list)
    change_requests: List[ThreadReview] = field(default_factory=list)
    assignee_id: Optional[str] = None
    assignment_expires_at: Optional[str] = None
    claim_lease_id: Optional[str] = None
    work_started_at: Optional[str] = None
    elision: Optional[PackElision] = None
    parent_grounding: Optional[ParentGrounding] = None
    as_of: Optional[int] = None
    next_message_cursor: Optional[str] = None
    #: What the last holder that wrote a checkpoint left for the next one.
    checkpoint: Optional[ClaimCheckpoint] = None


@dataclass(kw_only=True)
class StoredEvent(Model):
    """A row of ``GET /workspaces/{id}/events``. ``type`` is the wire's ``$type``;
    ``payload`` is the event itself, shaped by ``kind``."""

    type: str
    id: int
    lsn: int
    kind: str
    payload: Any
    occurred_at: str
    prev_hash: str
    content_hash: str
    workspace_id: Optional[str] = None
    channel_id: Optional[str] = None
    thread_id: Optional[str] = None
    content_key: Optional[str] = None
    traceparent: Optional[str] = None
    tracestate: Optional[str] = None


@dataclass(kw_only=True)
class ApprovalGate(Model):
    id: str
    workspace_id: str
    requested_by: str
    prompt: str
    #: ``pending``, ``accepted``, ``declined`` or ``cancelled``.
    state: str
    created_at: str
    thread_id: Optional[str] = None
    schema: Any = None
    content: Any = None
    resolved_by: Optional[str] = None
    requested_actor_id: Optional[str] = None
    resolved_actor_id: Optional[str] = None
    resolved_at: Optional[str] = None
    #: ``low``, ``medium`` or ``high``.
    risk: Optional[str] = None
    decided_via: Any = None
    #: ``request``, ``review_round_cap`` or ``failed_claims``.
    kind: Optional[str] = None


@dataclass(kw_only=True)
class ModelRequest(Model):
    """A model's accept waiting on a person's confirmation."""

    member_id: str
    expires_at: str
    client_name: Optional[str] = None
    client_version: Optional[str] = None
    client_id: Optional[str] = None
    client_source: Optional[str] = None


@dataclass(kw_only=True)
class ApprovalGateView(Model):
    """A pending gate with the ``request_state`` its answer must echo."""

    gate: ApprovalGate
    request_state: str
    model_request: Optional[ModelRequest] = None


@dataclass(kw_only=True)
class FootprintItem(Model):
    #: ``path``, ``glob``, ``crate``, ``lane``, ``branch`` or ``slot``.
    kind: str
    value: str


@dataclass(kw_only=True)
class Footprint(Model):
    """What a thread will touch, read by ``claim_next`` before handing it out."""

    repo: str
    #: ``exclusive`` or ``shared``.
    mode: str
    items: List[FootprintItem]


@dataclass(kw_only=True)
class DelegationGrant(Model):
    id: str
    workspace_id: str
    subject_id: str
    delegate_id: str
    capabilities: List[str]
    purpose: str
    authorized_by: str
    expires_at: str
    created_at: str
    revoked_at: Optional[str] = None


@dataclass(kw_only=True)
class DelegatedToken(Model):
    """A grant exchanged for a token. ``token.secret`` is returned here once."""

    grant_id: str
    delegate_id: str
    token: MintedToken


__all__ = [
    "ApprovalGate",
    "ApprovalGateView",
    "DelegatedToken",
    "DelegationGrant",
    "Footprint",
    "FootprintItem",
    "ModelRequest",
    "ReviewPacket",
    "ReviewStatus",
    "AcceptedDecision",
    "Artifact",
    "Channel",
    "ClaimedThread",
    "CreatedAgent",
    "GlossaryTerm",
    "ImportResult",
    "Member",
    "Message",
    "MessageEditView",
    "MintedToken",
    "Model",
    "PackElision",
    "ParentGrounding",
    "Reference",
    "StoredEvent",
    "StrongRef",
    "Thread",
    "ThreadContext",
    "ThreadBrief",
    "ThreadResult",
    "ThreadReview",
    "ThreadTransition",
    "TokenQuota",
    "TokenSummary",
    "Workspace",
]
