//! Per-channel authorization.
//!
//! Public channels are open to the whole workspace (no `channel_members` rows
//! required); private channels are gated to explicit members. The DM system
//! channel (`__dm__`) is exempt — DM and group-DM membership is enforced
//! per-conversation by the `dm` / `group_dm` participant checks, which remain
//! authoritative.

use maidan_store::Store;
use maidan_types::{
    ApprovalGate, Channel, ChannelId, MemberId, MessageId, Thread, ThreadBlock, ThreadId,
    ThreadStatusDeclaration, WorkspaceId, DM_CHANNEL_NAME,
};

use crate::{AuthContext, AuthError};

/// Ensure the caller may access `channel_id`. Verifies the workspace first
/// (tenant isolation), then — for a private, non-DM channel — that the caller
/// has a `channel_members` row.
pub async fn ensure_channel_access(
    store: &dyn Store,
    auth: &AuthContext,
    channel_id: ChannelId,
) -> Result<(), AuthError> {
    let channel = store.get_channel(channel_id).await?;
    auth.ensure_workspace(channel.workspace_id)?;
    if !channel.private || channel.name == DM_CHANNEL_NAME {
        return Ok(());
    }
    if store
        .channel_is_member(channel_id, auth.member_id())
        .await?
    {
        Ok(())
    } else {
        Err(AuthError::Forbidden(
            "caller is not a member of this private channel".into(),
        ))
    }
}

/// The bool form of [`ensure_channel_access`], for filtering result sets
/// (e.g. search hits) rather than short-circuiting a request. `Forbidden`
/// becomes `false`; store errors still propagate.
pub async fn can_access_channel(
    store: &dyn Store,
    auth: &AuthContext,
    channel_id: ChannelId,
) -> Result<bool, AuthError> {
    match ensure_channel_access(store, auth, channel_id).await {
        Ok(()) => Ok(true),
        Err(AuthError::Forbidden(_)) => Ok(false),
        Err(e) => Err(e),
    }
}

/// Whether a member sees `channel` in a listing: public channels and the DM
/// system channel always, a private channel only with a membership row. The
/// one definition behind [`visible_channels`] and [`private_channel_deny_set`].
fn listed_for_member(channel: &Channel, is_member: bool) -> bool {
    !channel.private || channel.name == DM_CHANNEL_NAME || is_member
}

/// The channels in `workspace_id` the caller may see listed, in one store
/// query (REST and MCP `list_channels`).
pub async fn visible_channels(
    store: &dyn Store,
    auth: &AuthContext,
    workspace_id: WorkspaceId,
) -> Result<Vec<Channel>, AuthError> {
    Ok(store
        .list_channels_with_membership(workspace_id, auth.member_id())
        .await?
        .into_iter()
        .filter(|(channel, is_member)| listed_for_member(channel, *is_member))
        .map(|(channel, _)| channel)
        .collect())
}

/// The private (non-DM) channels in `workspace_id` the caller is **not** a
/// member of — the set to exclude at the query level so inaccessible hits don't
/// crowd out a search's requested `limit`. DM threads are intentionally excluded: DM access is
/// participant-based, not channel-membership, so it stays with the
/// authoritative thread-level post-filter. This is a *pre-filter*, never the
/// sole check. One store query, however many private channels there are.
pub async fn private_channel_deny_set(
    store: &dyn Store,
    auth: &AuthContext,
    workspace_id: WorkspaceId,
) -> Result<Vec<ChannelId>, AuthError> {
    Ok(store
        .list_channels_with_membership(workspace_id, auth.member_id())
        .await?
        .into_iter()
        .filter(|(channel, is_member)| !listed_for_member(channel, *is_member))
        .map(|(channel, _)| channel.id)
        .collect())
}

/// Ensure the caller participates in the DM / group-DM conversation backing
/// `thread_id`. DM threads all live in the one `__dm__` system channel, so
/// `ensure_channel_access` can't gate them per-conversation — this resolves the
/// specific conversation and checks membership. A `__dm__` thread with no
/// resolvable conversation is treated as inaccessible (defensive).
pub async fn ensure_dm_participant(
    store: &dyn Store,
    auth: &AuthContext,
    thread_id: ThreadId,
) -> Result<(), AuthError> {
    let me = auth.member_id();
    if let Some(dm) = store.dm_conversation_for_thread(thread_id).await? {
        if dm.member_low_id == me || dm.member_high_id == me {
            return Ok(());
        }
    } else if let Some(gdm) = store.group_dm_conversation_for_thread(thread_id).await?
        && gdm.member_ids.contains(&me)
    {
        return Ok(());
    }
    Err(AuthError::Forbidden(
        "caller is not a participant of this DM conversation".into(),
    ))
}

/// A thread's resolved location, returned by [`authorize_thread`]. Mirrors the
/// router's `ThreadContext` fields so a handler that previously kept a `ctx` from
/// `resolve_thread_context` reads it unchanged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThreadScope {
    pub workspace_id: WorkspaceId,
    pub channel_id: ChannelId,
    pub thread_id: ThreadId,
}

/// Resolve a thread's workspace + channel **and** authorize the caller in a
/// single pass. Most write handlers used to call `resolve_thread_context`
/// (get_thread + get_channel) and then [`ensure_thread_access`] (the same two
/// fetches again); this does the fetch once and returns the [`ThreadScope`] the
/// handler needs. The access rule is identical to [`ensure_thread_access`] —
/// workspace isolation, then DM-conversation participation for a `__dm__`
/// thread or `channel_members` for a private channel.
///
/// Listings that filter in the query use the store's SQL form of this rule
/// (`maidan-store/src/thread_access.rs`); a change here changes it too, and
/// `maidan-store/tests/thread_access.rs` fails until they agree.
pub async fn authorize_thread(
    store: &dyn Store,
    auth: &AuthContext,
    thread_id: ThreadId,
) -> Result<ThreadScope, AuthError> {
    let thread = store.get_thread(thread_id).await?;
    let channel = store.get_channel(thread.channel_id).await?;
    let scope = ThreadScope {
        workspace_id: channel.workspace_id,
        channel_id: channel.id,
        thread_id,
    };
    auth.ensure_workspace(channel.workspace_id)?;
    if channel.name == DM_CHANNEL_NAME {
        ensure_dm_participant(store, auth, thread_id).await?;
    } else if channel.private
        && !store
            .channel_is_member(channel.id, auth.member_id())
            .await?
    {
        return Err(AuthError::Forbidden(
            "caller is not a member of this private channel".into(),
        ));
    }
    Ok(scope)
}

/// Ensure the caller may access `thread_id`. For a normal channel this is
/// channel access; for a `__dm__` thread it is DM-conversation participation —
/// closing the gap where a DM thread was readable via the generic thread route
/// by any workspace member. Delegates to [`authorize_thread`] so the rule stays
/// single-sourced.
pub async fn ensure_thread_access(
    store: &dyn Store,
    auth: &AuthContext,
    thread_id: ThreadId,
) -> Result<(), AuthError> {
    authorize_thread(store, auth, thread_id).await.map(|_| ())
}

/// The bool form of [`ensure_thread_access`], for filtering aggregate result
/// sets (search hits, workspace-context threads) per-thread — this is
/// DM-participant-aware, unlike the channel-keyed [`can_access_channel`], which
/// exempts the shared `__dm__` channel and so leaked DM content into aggregate
/// reads. `Forbidden` becomes `false`; store errors propagate.
pub async fn can_access_thread(
    store: &dyn Store,
    auth: &AuthContext,
    thread_id: ThreadId,
) -> Result<bool, AuthError> {
    match ensure_thread_access(store, auth, thread_id).await {
        Ok(()) => Ok(true),
        Err(AuthError::Forbidden(_)) => Ok(false),
        Err(e) => Err(e),
    }
}

/// Whether the caller may read `gate`: it is in the caller's workspace and,
/// when it sits on a thread, the caller can read that thread. A gate's prompt
/// and content come from its thread, so a gate is no wider than the thread;
/// the listings filter by the same rule in SQL (`readable_row`). A gate the
/// caller cannot read is answered as not found, never as forbidden, so its id
/// is not an oracle.
pub async fn can_read_gate(
    store: &dyn Store,
    auth: &AuthContext,
    gate: &ApprovalGate,
) -> Result<bool, AuthError> {
    if gate.workspace_id != auth.workspace_id() {
        return Ok(false);
    }
    match gate.thread_id {
        Some(thread_id) => can_access_thread(store, auth, thread_id).await,
        None => Ok(true),
    }
}

/// Whether the caller may read the artifact `sha256` (canonical lowercase
/// hex): its workspace holds a ref, and every thread there that references
/// the artifact is one the caller can read, unless the caller uploaded it.
/// The store holds the rule (`Store::artifact_visible_to`) so every surface
/// that serves bytes or metadata asks the same question. A caller that may
/// not read it gets the same answer as for an artifact that does not exist.
pub async fn can_read_artifact(
    store: &dyn Store,
    auth: &AuthContext,
    sha256: &str,
) -> Result<bool, AuthError> {
    Ok(store
        .artifact_visible_to(auth.workspace_id(), auth.member_id(), sha256)
        .await?)
}

/// Whether `member_id` is a workspace admin for what falls to admins: a member
/// holding a live `token:admin` token, or the caller itself acting with
/// `token:admin` (a session carries no token row). A delegate's grant never
/// lends it.
async fn is_workspace_admin(
    store: &dyn Store,
    auth: &AuthContext,
    workspace_id: WorkspaceId,
    member_id: MemberId,
) -> Result<bool, AuthError> {
    let now = chrono::Utc::now();
    Ok(
        (auth.member_id() == member_id && auth.has_capability(crate::TOKEN_ADMIN))
            || (auth.delegation_grant_id().is_none()
                && store
                    .list_api_tokens_for_member(workspace_id, member_id)
                    .await?
                    .iter()
                    .any(|t| {
                        t.revoked_at.is_none()
                            && t.expires_at.is_none_or(|at| at > now)
                            && t.capabilities.iter().any(|c| c == crate::TOKEN_ADMIN)
                    })),
    )
}

/// The reviews that name no reviewer and fall to `member_id`: those it owns,
/// and, when it is a workspace admin, those nobody owns. Every thread is
/// filtered by the caller's access, so a private channel's review never
/// reaches someone who cannot open it.
pub async fn visible_unassigned_reviews(
    store: &dyn Store,
    auth: &AuthContext,
    workspace_id: WorkspaceId,
    member_id: MemberId,
) -> Result<Vec<Thread>, AuthError> {
    let is_admin = is_workspace_admin(store, auth, workspace_id, member_id).await?;
    let mut visible = Vec::new();
    for thread in store
        .list_unassigned_reviews(workspace_id, member_id, is_admin)
        .await?
    {
        if can_access_thread(store, auth, thread.id).await? {
            visible.push(thread);
        }
    }
    Ok(visible)
}

/// A thread waiting on a human: its id, title, owner, and why.
pub type HumanWait<T> = (ThreadId, Option<String>, Option<MemberId>, T);

/// What waits on a human and reaches `member_id`.
#[derive(Debug, Default)]
pub struct HumanWaits {
    /// Threads blocked on a human or a gate.
    pub blocked: Vec<HumanWait<ThreadBlock>>,
    /// Agents' questions (`needs_input`).
    pub questions: Vec<HumanWait<ThreadStatusDeclaration>>,
    /// Agents' questions that offer options.
    pub asked: Vec<HumanWait<maidan_types::ThreadQuestion>>,
}

/// A person wrote `message` on the thread. It supersedes what the agent
/// declared there, which described work the reply has moved on, and it answers
/// the question open on the thread, unless someone wrote it for them: only the
/// person answers. Best effort, because the message is already posted.
pub async fn person_replied(
    store: &dyn Store,
    auth: &AuthContext,
    workspace_id: WorkspaceId,
    message: &maidan_types::Message,
) {
    let person = store
        .get_member_in(workspace_id, auth.member_id())
        .await
        .is_ok_and(|m| m.kind == maidan_types::MemberKind::Human);
    if !person {
        return;
    }
    let mut done = store.clear_thread_status(message.thread_id).await.map(drop);
    if auth.actor_id() == auth.member_id() {
        done = done.and(
            store
                .answer_thread_question_by_message(message)
                .await
                .map(drop),
        );
    }
    if let Err(err) = done {
        tracing::warn!(
            thread_id = %message.thread_id.0,
            error = %err,
            "a person's reply did not clear what the agent waits on"
        );
    }
}

/// The blocked threads and agents' questions that reach `member_id`. A thread
/// reaches its owner, and one with no owner reaches the workspace's admins. A
/// question the owner asked itself also goes to the admins, since the asker
/// cannot be the one to answer. Every thread is filtered by the caller's
/// access, so a private channel's wait never reaches someone who cannot open it.
pub async fn visible_human_waits(
    store: &dyn Store,
    auth: &AuthContext,
    workspace_id: WorkspaceId,
    member_id: MemberId,
) -> Result<HumanWaits, AuthError> {
    let is_admin = is_workspace_admin(store, auth, workspace_id, member_id).await?;
    let mut waits = HumanWaits::default();
    for (tid, title, owner, block) in store.list_human_gate_blocked_threads(workspace_id).await? {
        let reaches = owner == Some(member_id) || (owner.is_none() && is_admin);
        if reaches && can_access_thread(store, auth, tid).await? {
            waits.blocked.push((tid, title, owner, block));
        }
    }
    let reaches = |owner: Option<MemberId>, asker: MemberId| {
        let answerer = owner.filter(|o| *o != asker);
        asker != member_id && (answerer == Some(member_id) || (answerer.is_none() && is_admin))
    };
    let asked = store.list_open_thread_questions(workspace_id).await?;
    for (tid, title, owner, question) in store.list_threads_needing_input(workspace_id).await? {
        // The declaration that came with a question says the same thing.
        let twice = asked
            .iter()
            .any(|(t, _, _, q)| *t == tid && q.asked_by == question.declared_by);
        if !twice
            && reaches(owner, question.declared_by)
            && can_access_thread(store, auth, tid).await?
        {
            waits.questions.push((tid, title, owner, question));
        }
    }
    for (tid, title, owner, question) in asked {
        if reaches(owner, question.asked_by) && can_access_thread(store, auth, tid).await? {
            waits.asked.push((tid, title, owner, question));
        }
    }
    Ok(waits)
}

/// A message's resolved location, returned by [`authorize_message`]. Mirrors the
/// router's `MessageChain` fields so a handler that previously kept a `chain` from
/// `resolve_message_chain` reads it unchanged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MessageScope {
    pub workspace_id: WorkspaceId,
    pub channel_id: ChannelId,
    pub thread_id: ThreadId,
    pub message_id: MessageId,
}

/// Resolve a message's workspace/channel/thread **and** authorize the caller in
/// one pass — the message-keyed twin of [`authorize_thread`], for handlers that
/// used `resolve_message_chain` (get_message + thread + channel) and then
/// `ensure_thread_access` (thread + channel again).
pub async fn authorize_message(
    store: &dyn Store,
    auth: &AuthContext,
    message_id: MessageId,
) -> Result<MessageScope, AuthError> {
    let message = store.get_message(message_id).await?;
    let thread = authorize_thread(store, auth, message.thread_id).await?;
    Ok(MessageScope {
        workspace_id: thread.workspace_id,
        channel_id: thread.channel_id,
        thread_id: thread.thread_id,
        message_id,
    })
}

/// Ensure the caller may access the channel that owns `message_id`. Delegates
/// to [`authorize_message`] so the rule stays single-sourced.
pub async fn ensure_message_access(
    store: &dyn Store,
    auth: &AuthContext,
    message_id: MessageId,
) -> Result<(), AuthError> {
    authorize_message(store, auth, message_id).await.map(|_| ())
}

/// Why a WASI handler target was refused.
///
/// The distinction is the point. A malformed sha and a sha this workspace does
/// not own are both the caller's problem, and both become a `400` — deliberately
/// with the same message, so registration is not an oracle for which artifacts
/// exist. A store that could not answer is a different thing entirely: reporting
/// it as a bad request tells the caller to fix a request that was fine, and
/// hides an outage behind a validation error. `Store` carries through to
/// whatever each surface already does with a store failure.
#[derive(Debug, thiserror::Error)]
pub enum WasiTargetError {
    #[error("{0}")]
    Invalid(String),
    #[error("could not resolve handler_target: {0}")]
    Store(#[from] maidan_store::StoreError),
}

/// Resolve a WASI slash handler's `handler_target` to the sha the workspace may
/// actually run.
///
/// `handler_target` is a content hash, not a URL, so a registration names bytes
/// in the shared artifact store. Artifacts are deduplicated across tenants and
/// carry no `workspace_id` of their own — the access link is what makes them
/// belong to anyone — so an unchecked registration could name any sha on the
/// instance and have Maidan **execute** it.
///
/// Checked at registration as well as at dispatch, because the two answer
/// different questions. Dispatch asks "may this run now?" and must keep asking,
/// since a workspace can lose an artifact after the fact. Registration asks
/// "can this ever run?" — and accepting a configuration that can never be
/// honoured is worse than refusing it, because the failure surfaces later, to a
/// different person, as a broken command rather than a rejected form.
///
/// Both failures return the same message on purpose: "this sha is not yours"
/// and "this sha does not exist" must be indistinguishable, or registration
/// becomes an oracle for which artifacts exist on the instance.
pub async fn resolve_wasi_handler_target(
    store: &dyn Store,
    workspace_id: WorkspaceId,
    target: &str,
) -> Result<String, WasiTargetError> {
    let hex = maidan_types::normalize_wasi_handler_target(target)
        .map_err(|e| WasiTargetError::Invalid(e.to_string()))?;
    if store.artifact_ref_exists(workspace_id, &hex).await? {
        Ok(hex)
    } else {
        Err(WasiTargetError::Invalid(
            "handler_target is not an artifact of this workspace — upload the module first"
                .to_string(),
        ))
    }
}
