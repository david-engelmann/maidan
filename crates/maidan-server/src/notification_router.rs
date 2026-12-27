//! Subscribes to the event bus and writes per-recipient notification rows.
//! Where the webhook worker fans events to per-workspace HTTP sinks, this
//! resolves an event to the *members* it concerns and writes one
//! `maidan_notifications` row each — the per-recipient delivery layer the
//! unified inbox reads. Routes @mentions and, for followers, new messages in a
//! followed channel/thread plus occupancy-changing lifecycle events for a
//! followed member, honoring each recipient's access and mute preferences.
//!
//! Every server replica runs this consumer, so the same event reaches each; the
//! write goes through `create_notification_if_absent` (unique on `(member_id,
//! source_log_id)`), so a replay or a second replica cannot double-notify. A
//! `MentionRecorded` and a `MessagePosted` are distinct events (distinct
//! `log_id`s), so a member mentioned in a channel they *also* follow gets both
//! a mention notification and a message-posted one — per-kind mute
//! (`message_posted`) is the control for follow-noise. A `ThreadResultSet`
//! additionally delegates to [`crate::result_delivery`], which arms one
//! delivery row per `deliver_to` target, and to the critical→`request_changes`
//! adapter (the close-gate). A change request (`ReviewSubmitted` with
//! `request_changes`) reaches the thread's last worker.
//!
//! Events that wait on a decision (an agent's `needs_input` question, a stalled
//! claim, a handoff, a failed check or blocked merge, a block, a failed
//! delivery, a spawn refusal, a change request, an approval gate) also reach
//! the thread's owner and the followers of the thread and its channel, so a
//! coordinator that follows its swarm's channels is woken by them
//! ([`attention_recipients`]). An intake proposal has no thread yet and
//! reaches the proposer's followers.

use std::collections::HashSet;
use std::time::Duration;

use maidan_bus::{BusItem, EventStream};
use maidan_types::{
    ChannelId, DeclaredStatus, Event, EventFilter, EventKind, MemberId, MessageId, NewNotification,
    NewWebPushOutbox, ReviewDecision, ThreadId, ThreadNoticeKind, WorkspaceId,
};
use tokio::sync::{mpsc, watch};
use tokio_stream::StreamExt;
use tracing::{info, warn};

use crate::state::AppState;

const RECONNECT_INITIAL: Duration = Duration::from_millis(100);
const RECONNECT_MAX: Duration = Duration::from_secs(5);

pub struct NotificationRouter {
    shutdown: watch::Sender<()>,
    handle: tokio::task::JoinHandle<()>,
}

impl NotificationRouter {
    pub fn spawn(state: AppState) -> Self {
        let (shutdown_tx, shutdown_rx) = watch::channel(());
        let handle = tokio::spawn(async move {
            run_bus_consumer(state, shutdown_rx).await;
        });
        Self {
            shutdown: shutdown_tx,
            handle,
        }
    }

    pub async fn shutdown(self) {
        let _ = self.shutdown.send(());
        let _ = self.handle.await;
    }
}

async fn run_bus_consumer(state: AppState, mut shutdown: watch::Receiver<()>) {
    let (stop_tx, mut stop_rx) = mpsc::channel::<()>(1);
    let stop_forward = stop_tx.clone();
    tokio::spawn(async move {
        let _ = shutdown.changed().await;
        let _ = stop_forward.send(()).await;
    });

    let mut backoff = RECONNECT_INITIAL;
    loop {
        let stream = match state.bus.subscribe(EventFilter::all()).await {
            Ok(s) => s,
            Err(err) => {
                warn!(error = %err, ?backoff, "notification router bus subscribe failed; retrying");
                if tokio::time::timeout(backoff, stop_rx.recv()).await.is_ok() {
                    return;
                }
                backoff = (backoff * 2).min(RECONNECT_MAX);
                continue;
            }
        };
        backoff = RECONNECT_INITIAL;
        info!("notification router attached to bus");
        let seed = match crate::event_stream::attach_watermark(&state).await {
            Ok(head) => head,
            Err(err) => {
                warn!(error = %err, ?backoff, "notification router could not read the log head; retrying");
                if tokio::time::timeout(backoff, stop_rx.recv()).await.is_ok() {
                    return;
                }
                backoff = (backoff * 2).min(RECONNECT_MAX);
                continue;
            }
        };
        if consume_bus(stream, seed, &state, &mut stop_rx).await {
            return;
        }
        warn!("notification router bus stream ended; resubscribing");
    }
}

async fn consume_bus(
    mut stream: EventStream,
    seed: i64,
    state: &AppState,
    stop_rx: &mut mpsc::Receiver<()>,
) -> bool {
    let mut watermark: i64 = seed;
    loop {
        tokio::select! {
            item = stream.next() => {
                match item {
                    Some(BusItem::Event(envelope)) => {
                        watermark = watermark.max(envelope.log_id);
                        if let Err(err) = route_event(state, envelope.log_id, &envelope.event).await {
                            warn!(error = %err, "notification routing failed");
                        }
                    }
                    Some(BusItem::Lagged { skipped }) => {
                        warn!(skipped, watermark, "notification router bus subscriber lagged; resuming from log");
                        crate::subscribe_metrics::record_lag_resume("notification", "lagged");
                        match maidan_store::resume_from_log(state.store.as_ref(), watermark, |page| {
                            let state = state.clone();
                            async move {
                                for row in page {
                                    match crate::event_stream::envelope_from_stored(&row) {
                                        Ok(env) => {
                                            if let Err(err) = route_event(&state, env.log_id, &env.event).await {
                                                warn!(error = %err, "notification routing failed on lag resume");
                                            }
                                        }
                                        Err(err) => {
                                            warn!(error = %err, id = row.id, "skip stored event on notification lag resume");
                                        }
                                    }
                                }
                            }
                        })
                        .await
                        {
                            Ok(hw) => {
                                watermark = watermark.max(hw);
                                crate::subscribe_metrics::record_lag_resume("notification", "resumed");
                            }
                            Err(err) => {
                                warn!(error = %err, "notification lag resume from log failed");
                                crate::subscribe_metrics::record_lag_resume("notification", "failed");
                            }
                        }
                    }
                    None => return false,
                }
            }
            _ = stop_rx.recv() => {
                info!("notification router bus consumer shutdown");
                return true;
            }
        }
    }
}

/// Resolve an event to the members it concerns and write a per-recipient
/// notification row for each — `MentionRecorded` → the mentioned member;
/// `MessagePosted` → the followers of its channel/thread minus the author;
/// lifecycle events → access-eligible followers of the affected member. Each
/// write is mute-checked and deduped on `(member_id, source_log_id)`, so event
/// replays and multiple replicas don't double-notify.
pub async fn route_event(state: &AppState, log_id: i64, event: &Event) -> Result<(), String> {
    match event {
        Event::MentionRecorded {
            workspace_id,
            thread_id,
            message_id,
            member_id,
            ..
        } => {
            // A federated mention is remapped into the peer's workspace with its
            // member id as the peer wrote it, so the id may name a member of
            // another workspace on this server, or one who has left.
            if !member_in_workspace(state, *workspace_id, *member_id).await? {
                return Ok(());
            }
            // The mention event carries no channel; resolve it (best-effort) so the
            // inbox can render + RBAC-scope the notification.
            let channel_id = state
                .store
                .get_thread(*thread_id)
                .await
                .ok()
                .map(|t| t.channel_id);
            notify(
                state,
                *workspace_id,
                *member_id,
                EventKind::MentionRecorded,
                log_id,
                channel_id,
                Some(*thread_id),
                Some(*message_id),
                None,
            )
            .await?;
        }
        Event::MessagePosted {
            workspace_id,
            channel_id,
            thread_id,
            dm_conversation_id,
            message,
            ..
        } => {
            // DMs live in the shared `__dm__` channel and aren't "followed" — skip.
            if dm_conversation_id.is_some() {
                return Ok(());
            }
            // Slack projector egress: if this thread is linked to a Slack
            // channel and the message didn't originate in Slack, queue it for
            // the egress worker. A no-op unless a Slack sender is configured;
            // `log_id` dedups the every-replica enqueue.
            crate::slack::route_message_to_slack(state, log_id, *thread_id, message).await;
            // GitHub projector egress: same, for a linked issue/PR.
            crate::github::route_message_to_github(state, log_id, *thread_id, message).await;
            // Followers of the channel and/or the thread, minus the author (you
            // don't get notified of your own message). The set dedups a member who
            // follows both; the DB unique index is the cross-replica backstop.
            let mut recipients: HashSet<MemberId> = HashSet::new();
            for m in state
                .store
                .channel_followers(*channel_id)
                .await
                .map_err(|e| e.to_string())?
            {
                recipients.insert(m);
            }
            for m in state
                .store
                .thread_followers(*thread_id)
                .await
                .map_err(|e| e.to_string())?
            {
                recipients.insert(m);
            }
            recipients.remove(&message.author_id);
            fan_out_message_posted(
                state,
                *workspace_id,
                recipients,
                log_id,
                *channel_id,
                *thread_id,
                message.id,
                message.author_id,
            )
            .await?;
        }
        Event::ClaimExpired {
            workspace_id,
            channel_id,
            thread_id,
            member_id,
            thread,
            ..
        } => {
            // W1: an expired claim means the task is stuck — its holder's lease
            // lapsed and it was reclaimed. If the thread has a durable owner,
            // notify them so they can re-steer or reassign. The dead holder is
            // the actor. Un-owned threads notify no one (the occupancy view /
            // `wait_for_claim_expired` already surface expiry).
            let mut recipients = HashSet::new();
            if let Some(owner_id) = thread.owner_id {
                recipients.insert(owner_id);
            }
            add_accessible_member_followers(
                state,
                *workspace_id,
                Some(*thread_id),
                vec![*member_id],
                &mut recipients,
            )
            .await?;
            for recipient_id in recipients {
                notify(
                    state,
                    *workspace_id,
                    recipient_id,
                    EventKind::ClaimExpired,
                    log_id,
                    Some(*channel_id),
                    Some(*thread_id),
                    None,
                    Some(*member_id),
                )
                .await?;
            }
        }
        Event::ClaimUnacknowledged {
            workspace_id,
            channel_id,
            thread_id,
            member_id,
            ..
        }
        | Event::ClaimStalled {
            workspace_id,
            channel_id,
            thread_id,
            member_id,
            ..
        } => {
            // A claim nobody acknowledged, or a live one that stalled, is stuck
            // work too: its holder took it and never started or went quiet.
            // A coordinator watches channels rather than each agent, so the
            // thread's and channel's followers hear as well as the owner and
            // the holder's followers; the holder is the actor.
            let recipients = attention_recipients(
                state,
                *workspace_id,
                *channel_id,
                *thread_id,
                &[*member_id],
                &[*member_id],
            )
            .await?;
            for recipient_id in recipients {
                notify(
                    state,
                    *workspace_id,
                    recipient_id,
                    event.kind(),
                    log_id,
                    Some(*channel_id),
                    Some(*thread_id),
                    None,
                    Some(*member_id),
                )
                .await?;
            }
        }
        Event::ClaimFailed {
            workspace_id,
            channel_id,
            thread_id,
            member_id,
            ..
        } => {
            let mut recipients = HashSet::new();
            add_accessible_member_followers(
                state,
                *workspace_id,
                Some(*thread_id),
                vec![*member_id],
                &mut recipients,
            )
            .await?;
            for recipient_id in recipients {
                notify(
                    state,
                    *workspace_id,
                    recipient_id,
                    EventKind::ClaimFailed,
                    log_id,
                    Some(*channel_id),
                    Some(*thread_id),
                    None,
                    Some(*member_id),
                )
                .await?;
            }
        }
        Event::MemberFrozen {
            workspace_id,
            member_id,
            frozen_by: actor_id,
            ..
        }
        | Event::MemberUnfrozen {
            workspace_id,
            member_id,
            unfrozen_by: actor_id,
            ..
        } => {
            // A freeze drops every claim the member holds and an unfreeze lets
            // them claim again: an occupancy change for a followed member, like
            // `ClaimFailed`. Their followers are the ones watching their work;
            // the frozen member finds out when `claim_next` refuses them, and
            // the operator did it. No thread, so no per-thread access check.
            let mut recipients = HashSet::new();
            add_accessible_member_followers(
                state,
                *workspace_id,
                None,
                vec![*member_id],
                &mut recipients,
            )
            .await?;
            for recipient_id in recipients {
                notify(
                    state,
                    *workspace_id,
                    recipient_id,
                    event.kind(),
                    log_id,
                    None,
                    None,
                    None,
                    Some(*actor_id),
                )
                .await?;
            }
        }
        Event::ThreadAssignmentChanged {
            workspace_id,
            channel_id,
            thread_id,
            actor_id,
            previous_assignee_id,
            assignee_id,
            ..
        } => {
            let mut recipients = HashSet::new();
            add_accessible_member_followers(
                state,
                *workspace_id,
                Some(*thread_id),
                previous_assignee_id
                    .iter()
                    .chain(assignee_id.iter())
                    .copied()
                    .collect(),
                &mut recipients,
            )
            .await?;
            for recipient_id in recipients {
                notify(
                    state,
                    *workspace_id,
                    recipient_id,
                    EventKind::ThreadAssignmentChanged,
                    log_id,
                    Some(*channel_id),
                    Some(*thread_id),
                    None,
                    Some(*actor_id),
                )
                .await?;
            }
        }
        Event::ThreadStateChanged {
            workspace_id,
            channel_id,
            thread_id,
            actor_id,
            thread,
            previous_assignee_id,
            ..
        } => {
            let mut recipients = HashSet::new();
            // A cancel, a close-abandoned or a close by someone else clears
            // the assignee before this event is written, so the member whose
            // claim it ended rides alongside: its followers hear as the
            // assignee's would have.
            add_accessible_member_followers(
                state,
                *workspace_id,
                Some(*thread_id),
                thread
                    .assignee_id
                    .into_iter()
                    .chain(*previous_assignee_id)
                    .collect(),
                &mut recipients,
            )
            .await?;
            // The former holder itself may still be building on work that no
            // longer counts, and its next fenced call is the only other way
            // it would find out. Not when it ended its own claim.
            if let Some(holder) = previous_assignee_id
                && holder != actor_id
                && member_can_read_thread(state, *workspace_id, *holder, *thread_id).await?
            {
                recipients.insert(*holder);
            }
            for recipient_id in recipients {
                notify(
                    state,
                    *workspace_id,
                    recipient_id,
                    EventKind::ThreadStateChanged,
                    log_id,
                    Some(*channel_id),
                    Some(*thread_id),
                    None,
                    Some(*actor_id),
                )
                .await?;
            }
        }
        Event::ThreadLanded {
            workspace_id,
            channel_id,
            thread_id,
            ..
        } => {
            // G-dev-7: the work landed (its linked PR merged). Reach the people
            // accountable for or watching the thread — its durable owner (if
            // any) plus its followers. Per-recipient mutes are honored by
            // `notify`. No member actor: the merger is a GitHub login, not a
            // member. A PR merge is infrequent (not a hot path like
            // MessagePosted), so a per-recipient loop over the small union is
            // fine.
            let mut recipients: HashSet<MemberId> = HashSet::new();
            if let Ok(thread) = state.store.get_thread(*thread_id).await
                && let Some(owner_id) = thread.owner_id
            {
                recipients.insert(owner_id);
            }
            match state.store.thread_followers(*thread_id).await {
                Ok(followers) => recipients.extend(followers),
                Err(err) => tracing::warn!(error = %err, "thread_landed: follower lookup failed"),
            }
            for member_id in recipients {
                notify(
                    state,
                    *workspace_id,
                    member_id,
                    EventKind::ThreadLanded,
                    log_id,
                    Some(*channel_id),
                    Some(*thread_id),
                    None,
                    None,
                )
                .await?;
            }
        }
        Event::ReviewSubmitted {
            workspace_id,
            channel_id,
            thread_id,
            reviewer_id,
            actor_id,
            decision: ReviewDecision::RequestChanges,
            worker_id,
            ..
        } => {
            // A change request goes to the thread's last worker: the member who
            // most recently took hold of it, which the store resolved in the
            // verdict's transaction. Not the live assignee, because a worker
            // releases the claim when it hands the thread to review; and not
            // whoever set the result, because a review agent's own result
            // replaces the worker's. A verdict is never news to the member who
            // gave it, nor to the delegate that gave it for them.
            //
            // The owner and the thread's and channel's followers hear too: a
            // coordinator re-plans when work is sent back, and it learns that
            // from the channels it follows. Not the worker's followers: the
            // worker itself is told, and that is who acts.
            let actors: Vec<MemberId> = std::iter::once(*reviewer_id).chain(*actor_id).collect();
            let mut recipients =
                attention_recipients(state, *workspace_id, *channel_id, *thread_id, &[], &actors)
                    .await?;
            if let Some(worker_id) = worker_id
                && !actors.contains(worker_id)
                && member_can_read_thread(state, *workspace_id, *worker_id, *thread_id).await?
            {
                recipients.insert(*worker_id);
            }
            for recipient_id in recipients {
                notify(
                    state,
                    *workspace_id,
                    recipient_id,
                    EventKind::ReviewSubmitted,
                    log_id,
                    Some(*channel_id),
                    Some(*thread_id),
                    None,
                    Some(*reviewer_id),
                )
                .await?;
            }
        }
        Event::StatusDeclared {
            workspace_id,
            channel_id,
            thread_id,
            status: DeclaredStatus::NeedsInput,
            declared_by,
            ..
        } => {
            // An agent asking a question is the one declaration somebody has
            // to answer; `working`, `needs_review`, `blocked` and `done` are
            // reported elsewhere (claims, reviews, blocks, results), so only
            // `needs_input` becomes a notification. The agent's followers hear
            // it with the thread's owner and followers.
            notify_attention(
                state,
                log_id,
                event.kind(),
                *workspace_id,
                *channel_id,
                *thread_id,
                &[*declared_by],
                Some(*declared_by),
            )
            .await?;
        }
        Event::ThreadNotice {
            workspace_id,
            channel_id,
            thread_id,
            notice: ThreadNoticeKind::CiFailed | ThreadNoticeKind::GateBlocked,
            ..
        } => {
            // A failed check or a newly blocked merge needs a decision; the
            // other notices (opened, done, clear, queued, deployed) are
            // progress a supervisor reads when it next looks. No member
            // acted: the change sweep read GitHub.
            let worker = state
                .store
                .get_thread(*thread_id)
                .await
                .ok()
                .and_then(|t| t.assignee_id);
            notify_attention(
                state,
                log_id,
                event.kind(),
                *workspace_id,
                *channel_id,
                *thread_id,
                worker.as_slice(),
                None,
            )
            .await?;
        }
        Event::ThreadHandoff {
            workspace_id,
            channel_id,
            thread_id,
            ..
        } => {
            // A task that stopped converging waits on a person or a
            // coordinator now. The server did it, so there is no actor and no
            // member to follow.
            notify_attention(
                state,
                log_id,
                event.kind(),
                *workspace_id,
                *channel_id,
                *thread_id,
                &[],
                None,
            )
            .await?;
        }
        Event::ResultDeliveryFailed {
            workspace_id,
            channel_id,
            thread_id,
            ..
        } => {
            notify_delivery_failed(state, log_id, *workspace_id, *channel_id, *thread_id).await?;
        }
        Event::ThreadBlocked {
            workspace_id,
            channel_id,
            thread_id,
            set_by,
            ..
        } => {
            // A parked thread is dispatched by nobody until someone clears
            // the block. Whoever set it already knows.
            let worker = state
                .store
                .get_thread(*thread_id)
                .await
                .ok()
                .and_then(|t| t.assignee_id);
            notify_attention(
                state,
                log_id,
                event.kind(),
                *workspace_id,
                *channel_id,
                *thread_id,
                worker.as_slice(),
                Some(*set_by),
            )
            .await?;
        }
        Event::ThreadSpawnDenied {
            workspace_id,
            channel_id,
            thread_id,
            member_id,
            ..
        } => {
            // A member pushing past the spawn budget is a plan going wrong;
            // the caller already got the refusal, so it is not told again.
            notify_attention(
                state,
                log_id,
                event.kind(),
                *workspace_id,
                *channel_id,
                *thread_id,
                member_id.as_slice(),
                *member_id,
            )
            .await?;
        }
        Event::IntakeProposed {
            workspace_id,
            proposed_by,
            ..
        } => {
            // An intake item has no thread or channel yet, so nothing to
            // follow but the proposer: a coordinator follows the agents and
            // people whose proposals it triages. Still a member of this
            // workspace is the only access there is to check.
            let mut recipients = HashSet::new();
            add_accessible_member_followers(
                state,
                *workspace_id,
                None,
                vec![*proposed_by],
                &mut recipients,
            )
            .await?;
            recipients.remove(proposed_by);
            for recipient_id in recipients {
                if !member_in_workspace(state, *workspace_id, recipient_id).await? {
                    continue;
                }
                notify(
                    state,
                    *workspace_id,
                    recipient_id,
                    EventKind::IntakeProposed,
                    log_id,
                    None,
                    None,
                    None,
                    Some(*proposed_by),
                )
                .await?;
            }
        }
        Event::ThreadResultSet {
            workspace_id,
            channel_id,
            thread_id,
            produced_by,
            ..
        } => {
            // A structured result may be aimed at an external surface. Fetch →
            // parse → per target, allowlist-check then enqueue (or record a
            // skip). Empty `deliver_to` is valid and writes nothing.
            crate::result_delivery::route_thread_result(state, log_id, *workspace_id, *thread_id)
                .await?;
            // A critical finding is a request_changes from the result producer.
            // Independent of deliver_to — thread-only results still block
            // close. A store hiccup must not undo delivery.
            if let Err(err) = crate::result_delivery::arm_critical_review(state, *thread_id).await {
                warn!(
                    error = %err,
                    %thread_id,
                    "critical review adapter failed; land-gate not armed"
                );
            }
            let mut recipients = HashSet::new();
            add_accessible_member_followers(
                state,
                *workspace_id,
                Some(*thread_id),
                vec![*produced_by],
                &mut recipients,
            )
            .await?;
            for recipient_id in recipients {
                notify(
                    state,
                    *workspace_id,
                    recipient_id,
                    EventKind::ThreadResultSet,
                    log_id,
                    Some(*channel_id),
                    Some(*thread_id),
                    None,
                    Some(*produced_by),
                )
                .await?;
            }
        }
        Event::ApprovalRequested {
            workspace_id,
            channel_id,
            thread_id,
            requested_by,
            ..
        } => {
            let recipients = match (channel_id, thread_id) {
                // A gate on a thread is held work a coordinator sees from the
                // channel it follows, as well as the requester's followers.
                (Some(channel_id), Some(thread_id)) => {
                    attention_recipients(
                        state,
                        *workspace_id,
                        *channel_id,
                        *thread_id,
                        &[*requested_by],
                        &[*requested_by],
                    )
                    .await?
                }
                _ => {
                    let mut recipients = HashSet::new();
                    add_accessible_member_followers(
                        state,
                        *workspace_id,
                        *thread_id,
                        vec![*requested_by],
                        &mut recipients,
                    )
                    .await?;
                    recipients
                }
            };
            for recipient_id in recipients {
                notify(
                    state,
                    *workspace_id,
                    recipient_id,
                    EventKind::ApprovalRequested,
                    log_id,
                    *channel_id,
                    *thread_id,
                    None,
                    Some(*requested_by),
                )
                .await?;
            }
        }
        Event::WaitTimedOut {
            workspace_id,
            channel_id,
            thread_id,
            ..
        } => {
            // G2/G4: a thread's wait timed out unsatisfied — the room must
            // reach a human (never invent a decision). Notify the thread's
            // durable owner (the accountable party) if one is set.
            // Mute-honoring via `notify`; no member actor (the timer fired).
            if let Ok(thread) = state.store.get_thread(*thread_id).await {
                let mut recipients = HashSet::new();
                if let Some(owner_id) = thread.owner_id {
                    recipients.insert(owner_id);
                }
                add_accessible_member_followers(
                    state,
                    *workspace_id,
                    Some(*thread_id),
                    thread.assignee_id.into_iter().collect(),
                    &mut recipients,
                )
                .await?;
                for recipient_id in recipients {
                    notify(
                        state,
                        *workspace_id,
                        recipient_id,
                        EventKind::WaitTimedOut,
                        log_id,
                        Some(*channel_id),
                        Some(*thread_id),
                        None,
                        None,
                    )
                    .await?;
                }
            }
        }
        _ => {}
    }
    Ok(())
}

/// Add the followers of `followed_ids` who can still read `thread_id`.
///
/// A follow edge is workspace-scoped when it is created, but channel and DM
/// membership can change later. Re-checking thread access at delivery time is
/// what prevents a durable member follow from becoming a private-channel leak.
async fn add_accessible_member_followers(
    state: &AppState,
    workspace_id: WorkspaceId,
    thread_id: Option<ThreadId>,
    followed_ids: Vec<MemberId>,
    recipients: &mut HashSet<MemberId>,
) -> Result<(), String> {
    for followed_id in followed_ids {
        for follower_id in state
            .store
            .member_followers(followed_id)
            .await
            .map_err(|e| e.to_string())?
        {
            let can_access = if let Some(thread_id) = thread_id {
                maidan_auth::member_can_access_thread(
                    state.store.as_ref(),
                    workspace_id,
                    follower_id,
                    thread_id,
                )
                .await
                .map_err(|e| e.to_string())?
            } else {
                true
            };
            if can_access {
                recipients.insert(follower_id);
            }
        }
    }
    Ok(())
}

/// Whether `member_id` belongs to `workspace_id` and can read `thread_id` now.
/// For a recipient the event names directly: the thread check alone takes the
/// workspace from the event, so it would pass a member of another workspace.
async fn member_can_read_thread(
    state: &AppState,
    workspace_id: WorkspaceId,
    member_id: MemberId,
    thread_id: ThreadId,
) -> Result<bool, String> {
    match state.store.get_member(member_id).await {
        Ok(member) if member.workspace_id == workspace_id && member.tombstoned_at.is_none() => {}
        Ok(_) | Err(maidan_store::StoreError::NotFound) => return Ok(false),
        Err(err) => return Err(err.to_string()),
    }
    maidan_auth::member_can_access_thread(state.store.as_ref(), workspace_id, member_id, thread_id)
        .await
        .map_err(|e| e.to_string())
}

/// Whether `member_id` is a live member of `workspace_id`.
async fn member_in_workspace(
    state: &AppState,
    workspace_id: WorkspaceId,
    member_id: MemberId,
) -> Result<bool, String> {
    match state.store.get_member(member_id).await {
        Ok(member) => Ok(member.workspace_id == workspace_id && member.tombstoned_at.is_none()),
        Err(maidan_store::StoreError::NotFound) => Ok(false),
        Err(err) => Err(err.to_string()),
    }
}

/// Who hears about something on a thread that needs a decision: the thread's
/// owner, the followers of the thread and of its channel, and the followers
/// of `followed` (the agent whose work it is). Each must still be a member of
/// the workspace who can read the thread now, because a follow outlives a
/// channel membership. `actors` are left out: an event is never news to the
/// member who caused it.
async fn attention_recipients(
    state: &AppState,
    workspace_id: WorkspaceId,
    channel_id: ChannelId,
    thread_id: ThreadId,
    followed: &[MemberId],
    actors: &[MemberId],
) -> Result<HashSet<MemberId>, String> {
    let mut candidates: HashSet<MemberId> = HashSet::new();
    match state.store.get_thread(thread_id).await {
        Ok(thread) => candidates.extend(thread.owner_id),
        Err(maidan_store::StoreError::NotFound) => {}
        Err(err) => return Err(err.to_string()),
    }
    candidates.extend(
        state
            .store
            .thread_followers(thread_id)
            .await
            .map_err(|e| e.to_string())?,
    );
    candidates.extend(
        state
            .store
            .channel_followers(channel_id)
            .await
            .map_err(|e| e.to_string())?,
    );
    for followed_id in followed {
        candidates.extend(
            state
                .store
                .member_followers(*followed_id)
                .await
                .map_err(|e| e.to_string())?,
        );
    }
    let mut recipients = HashSet::new();
    for member_id in candidates {
        if actors.contains(&member_id) {
            continue;
        }
        if member_can_read_thread(state, workspace_id, member_id, thread_id).await? {
            recipients.insert(member_id);
        }
    }
    Ok(recipients)
}

/// A result that did not reach one of its targets. The watchers
/// [`attention_recipients`] names hear it, and so do the two members who can
/// act on it whether or not they follow anything: the thread's creator, who
/// filed the task and is waiting on its result, and the member who produced
/// the result (the thread's assignee when no result is stored any more),
/// who can fix it and set it again. Before, a creator and a builder who
/// followed nothing were never told, and the task sat in review. Each still
/// has to be able to read the thread now. The egress worker failed the
/// delivery, so there is no actor to leave out.
async fn notify_delivery_failed(
    state: &AppState,
    log_id: i64,
    workspace_id: WorkspaceId,
    channel_id: ChannelId,
    thread_id: ThreadId,
) -> Result<(), String> {
    let thread = match state.store.get_thread(thread_id).await {
        Ok(thread) => Some(thread),
        Err(maidan_store::StoreError::NotFound) => None,
        Err(err) => return Err(err.to_string()),
    };
    let produced_by = state
        .store
        .get_thread_result(thread_id)
        .await
        .map_err(|e| e.to_string())?
        .map(|result| result.produced_by);
    let producer = produced_by.or_else(|| thread.as_ref().and_then(|t| t.assignee_id));
    let mut recipients = attention_recipients(
        state,
        workspace_id,
        channel_id,
        thread_id,
        producer.as_slice(),
        &[],
    )
    .await?;
    let creator = thread.as_ref().and_then(|t| t.created_by);
    for member_id in creator.into_iter().chain(producer) {
        if !recipients.contains(&member_id)
            && member_can_read_thread(state, workspace_id, member_id, thread_id).await?
        {
            recipients.insert(member_id);
        }
    }
    for recipient_id in recipients {
        notify(
            state,
            workspace_id,
            recipient_id,
            EventKind::ResultDeliveryFailed,
            log_id,
            Some(channel_id),
            Some(thread_id),
            None,
            None,
        )
        .await?;
    }
    Ok(())
}

/// Write `kind` for every [`attention_recipients`] of the event, with
/// `actor` as the notification's actor and the one member left out.
#[allow(clippy::too_many_arguments)]
async fn notify_attention(
    state: &AppState,
    log_id: i64,
    kind: EventKind,
    workspace_id: WorkspaceId,
    channel_id: ChannelId,
    thread_id: ThreadId,
    followed: &[MemberId],
    actor: Option<MemberId>,
) -> Result<(), String> {
    let actors: Vec<MemberId> = actor.into_iter().collect();
    let recipients = attention_recipients(
        state,
        workspace_id,
        channel_id,
        thread_id,
        followed,
        &actors,
    )
    .await?;
    for recipient_id in recipients {
        notify(
            state,
            workspace_id,
            recipient_id,
            kind,
            log_id,
            Some(channel_id),
            Some(thread_id),
            None,
            actor,
        )
        .await?;
    }
    Ok(())
}

/// Fan a `MessagePosted` out to its followers. The router is a serial bus
/// consumer, so a widely followed message must not head-of-line-block the
/// pipeline: mutes resolve in one query and the unmuted set is written in one
/// batch insert, so a fan-out to N followers is ~2 store round trips regardless
/// of N. A store error short-circuits (matching the prior `?`-in-loop
/// behaviour).
#[allow(clippy::too_many_arguments)]
async fn fan_out_message_posted(
    state: &AppState,
    workspace_id: WorkspaceId,
    recipients: HashSet<MemberId>,
    source_log_id: i64,
    channel_id: ChannelId,
    thread_id: ThreadId,
    message_id: MessageId,
    author_id: MemberId,
) -> Result<(), String> {
    // Resolve mutes for the whole recipient set in ONE query (was one
    // `is_notification_muted` per recipient). Write the unmuted set in ONE
    // `INSERT … ON CONFLICT DO NOTHING RETURNING` (was one insert per
    // recipient, concurrently). Together this collapses the fan-out to ~2 store
    // round trips (mute filter + batch insert) regardless of follower count.
    // `create_notifications_batch` returns only the rows it actually inserted,
    // so we meter + email exactly the new notifications (a dedup collision from
    // a replay / second replica is skipped).
    let recipients: Vec<MemberId> = recipients.into_iter().collect();
    let muted: HashSet<MemberId> = state
        .store
        .filter_muted_members(EventKind::MessagePosted, &recipients)
        .await
        .map_err(|e| e.to_string())?
        .into_iter()
        .collect();
    for _ in &muted {
        crate::metrics::record_notification_suppressed("muted");
    }
    // Leaf mute: members who muted this thread are dropped from the fan-out in
    // one batch query, alongside the kind-mute filter above.
    let thread_muted: HashSet<MemberId> = state
        .store
        .thread_muters(thread_id)
        .await
        .map_err(|e| e.to_string())?
        .into_iter()
        .collect();
    for m in &thread_muted {
        if !muted.contains(m) && recipients.contains(m) {
            crate::metrics::record_notification_suppressed("thread_muted");
        }
    }
    // Per-channel mute: members who muted this channel are dropped too — a
    // `MessagePosted` is the firehose that channel mute silences (a mention,
    // which breaks through, is a distinct `MentionRecorded` event, not this
    // path).
    let channel_muted: HashSet<MemberId> = state
        .store
        .channel_muters(channel_id)
        .await
        .map_err(|e| e.to_string())?
        .into_iter()
        .collect();
    for m in &channel_muted {
        if !muted.contains(m) && !thread_muted.contains(m) && recipients.contains(m) {
            crate::metrics::record_notification_suppressed("channel_muted");
        }
    }
    let new_rows: Vec<NewNotification> = recipients
        .into_iter()
        .filter(|m| !muted.contains(m) && !thread_muted.contains(m) && !channel_muted.contains(m))
        .map(|member_id| NewNotification {
            workspace_id,
            member_id,
            kind: EventKind::MessagePosted,
            source_log_id,
            channel_id: Some(channel_id),
            thread_id: Some(thread_id),
            message_id: Some(message_id),
            actor_id: Some(author_id),
        })
        .collect();
    if new_rows.is_empty() {
        return Ok(());
    }
    let created = state
        .store
        .create_notifications_batch(&new_rows)
        .await
        .map_err(|e| e.to_string())?;
    for n in &created {
        crate::metrics::record_notification_created(n.kind.as_str());
        // Off-platform email, only when a transport is configured — spawned so
        // a slow SMTP send never blocks routing (best-effort, not retried).
        if state.mail.is_some() {
            let st = state.clone();
            let (member_id, kind, log_id) = (n.member_id, n.kind, n.source_log_id);
            tokio::spawn(async move {
                deliver_notification_email(&st, workspace_id, member_id, kind, log_id).await;
            });
        }
        // Web Push, only when a sender is configured. Spawned so a slow push
        // service never blocks routing. A failed send is queued and retried.
        if state.web_push.is_some() {
            let st = state.clone();
            let (member_id, kind, log_id) = (n.member_id, n.kind, n.source_log_id);
            tokio::spawn(async move {
                deliver_notification_web_push(&st, member_id, kind, log_id).await;
            });
        }
    }
    Ok(())
}

/// Write one per-recipient notification unless the recipient has muted `kind`.
/// Returns whether a row was written (a mute or a dedup collision returns
/// `false`).
#[allow(clippy::too_many_arguments)]
async fn notify(
    state: &AppState,
    workspace_id: WorkspaceId,
    member_id: MemberId,
    kind: EventKind,
    source_log_id: i64,
    channel_id: Option<ChannelId>,
    thread_id: Option<ThreadId>,
    message_id: Option<MessageId>,
    actor_id: Option<MemberId>,
) -> Result<bool, String> {
    if state
        .store
        .is_notification_muted(member_id, kind)
        .await
        .map_err(|e| e.to_string())?
    {
        crate::metrics::record_notification_suppressed("muted");
        return Ok(false);
    }
    // Leaf mute: a member who muted this specific thread is not notified about
    // it, even for an otherwise-unmuted kind. A thread mute is the strongest
    // scope — it suppresses even a mention (you're done with this thread).
    if let Some(tid) = thread_id
        && state
            .store
            .is_thread_muted(member_id, tid)
            .await
            .map_err(|e| e.to_string())?
    {
        crate::metrics::record_notification_suppressed("thread_muted");
        return Ok(false);
    }
    // Per-channel mute: a member who muted this channel is not notified about
    // its firehose — EXCEPT a `MentionRecorded` breaks through (you muted the
    // noise but still want to be named). The thread mute above already covered
    // the "even mentions" case; an explicit kind mute (top) always wins.
    if kind != EventKind::MentionRecorded
        && let Some(cid) = channel_id
        && state
            .store
            .is_channel_muted(member_id, cid)
            .await
            .map_err(|e| e.to_string())?
    {
        crate::metrics::record_notification_suppressed("channel_muted");
        return Ok(false);
    }
    write_notification(
        state,
        workspace_id,
        member_id,
        kind,
        source_log_id,
        channel_id,
        thread_id,
        message_id,
        actor_id,
    )
    .await
}

/// Write one per-recipient notification for an **already-unmuted** recipient —
/// the tail of [`notify`], split out so the `MessagePosted` fan-out can batch
/// the mute check once and then write concurrently. Returns whether a row was
/// written (a dedup collision returns `false`); on a new row, meters it and
/// best-effort-spawns the off-platform email.
#[allow(clippy::too_many_arguments)]
async fn write_notification(
    state: &AppState,
    workspace_id: WorkspaceId,
    member_id: MemberId,
    kind: EventKind,
    source_log_id: i64,
    channel_id: Option<ChannelId>,
    thread_id: Option<ThreadId>,
    message_id: Option<MessageId>,
    actor_id: Option<MemberId>,
) -> Result<bool, String> {
    let created = state
        .store
        .create_notification_if_absent(NewNotification {
            workspace_id,
            member_id,
            kind,
            source_log_id,
            channel_id,
            thread_id,
            message_id,
            actor_id,
        })
        .await
        .map_err(|e| e.to_string())?;
    if created.is_some() {
        crate::metrics::record_notification_created(kind.as_str());
        // Off-platform email, only when a transport is configured. Spawned so a
        // slow/failing SMTP send never blocks event routing — best-effort (a
        // failure is logged + metered, not retried).
        if state.mail.is_some() {
            let st = state.clone();
            tokio::spawn(async move {
                deliver_notification_email(&st, workspace_id, member_id, kind, source_log_id).await;
            });
        }
        // Only a question is notified as this kind.
        if let (EventKind::StatusDeclared, Some(thread_id)) = (kind, thread_id) {
            crate::slack_answers::queue_question(
                state,
                workspace_id,
                member_id,
                thread_id,
                source_log_id,
            )
            .await;
        }
        // Web Push: notify iff no live WS (gated inside). A failed send is queued.
        if state.web_push.is_some() {
            let st = state.clone();
            tokio::spawn(async move {
                deliver_notification_web_push(&st, member_id, kind, source_log_id).await;
            });
        }
    }
    Ok(created.is_some())
}

/// The "recently active" window for presence-aware email routing, in seconds,
/// from `MAIDAN_EMAIL_PRESENCE_WINDOW_SECS`. When a positive value is set, a
/// notification email is skipped if the recipient was last seen within the
/// window — they are online and will see the in-app notification, so the email
/// would be redundant. Unset or `0` disables the guard: every opted-in
/// recipient is emailed, the behaviour (so this is a zero-change opt-in). Read
/// per call — cheap, and the send is already off the event-routing hot path.
fn presence_skip_window_secs() -> Option<i64> {
    std::env::var("MAIDAN_EMAIL_PRESENCE_WINDOW_SECS")
        .ok()
        .and_then(|s| s.parse::<i64>().ok())
        .filter(|&s| s > 0)
}

/// Deliver one notification to a member by email, if a transport is configured
/// and the member has a delivery address on file. Best-effort: a send failure
/// is logged + metered, never retried (a durable retrying queue is a
/// follow-up). Extracted so a test can await it directly rather than racing the
/// spawned task in [`notify`].
pub async fn deliver_notification_email(
    state: &AppState,
    workspace_id: WorkspaceId,
    member_id: MemberId,
    kind: EventKind,
    source_log_id: i64,
) {
    // Only enqueue when a transport is configured — the mail_worker does the
    // actual send, so a queue with no sender would just pile up.
    if state.mail.is_none() {
        return;
    }
    let address = match state.store.get_member_email(member_id).await {
        Ok(Some(a)) => a.email,
        Ok(None) => return, // member hasn't opted in / provided an address
        Err(err) => {
            warn!(error = %err, "notification email: address lookup failed");
            return;
        }
    };
    // Digest mode: a member in digest mode gets a periodic rollup from the
    // sweeper instead of a per-notification email — the two are mutually
    // exclusive, so suppress the immediate send here. A lookup error falls
    // through and sends (the immediate email is the safer default on an
    // uncertain mode).
    match state.store.get_delivery_mode(member_id).await {
        Ok(maidan_types::EmailDeliveryMode::Digest) => {
            crate::metrics::record_email_delivered("skipped_digest");
            return;
        }
        Ok(maidan_types::EmailDeliveryMode::Immediate) => {}
        Err(err) => {
            warn!(error = %err, "notification email: delivery-mode lookup failed");
        }
    }
    // Presence-aware routing: if the recipient was seen within the configured
    // window, skip the email — they are active and will see the in-app
    // notification. A negative idle (clock skew, last-seen in the future)
    // counts as active too. A lookup error falls through and sends (never drop
    // an email over a transient read). Opt-in: unset/0 window sends as before.
    if let Some(window_secs) = presence_skip_window_secs() {
        match state.store.get_member_last_seen(member_id).await {
            Ok(Some(last_seen)) => {
                let idle = chrono::Utc::now().signed_duration_since(last_seen);
                if idle.num_seconds() < window_secs {
                    crate::metrics::record_email_delivered("skipped_present");
                    return;
                }
            }
            Ok(None) => {} // never seen -> not active -> send
            Err(err) => {
                warn!(error = %err, "notification email: last-seen lookup failed");
            }
        }
    }
    let subject = "New Maidan notification".to_string();
    let body = format!(
        "You have a new notification in Maidan ({}). Open Maidan to view it.\n\n\
         (event #{})",
        kind.as_str(),
        source_log_id
    );
    // Durable delivery: enqueue to the mail outbox and let the mail_worker send
    // with retry/backoff + dead-lettering, instead of a best-effort send that
    // drops the email on a transient SMTP failure.
    match state
        .store
        .enqueue_mail(maidan_types::NewMailOutbox {
            // The row is attributable, so the operator DLQ can be scoped to a
            // tenant instead of showing everyone's mail to any workspace admin.
            workspace_id: Some(workspace_id),
            // Links the mail to the message's content key, so withdrawing the
            // message deletes it.
            source_log_id: Some(source_log_id),
            to_address: address,
            subject,
            body,
        })
        .await
    {
        Ok(Some(_)) => crate::metrics::record_email_delivered("enqueued"),
        Ok(None) => crate::metrics::record_email_delivered("skipped_withdrawn"),
        Err(err) => {
            warn!(error = %err, "notification email: enqueue failed");
            crate::metrics::record_email_delivered("failed");
        }
    }
}

/// The "live" window (seconds) for the Web Push presence gate: a member seen
/// within this window is treated as connected (they got the realtime WS event)
/// so a Web Push message is skipped. Web Push is "notify iff no live WS", so
/// unlike the email gate this window is always active.
const WEB_PUSH_LIVE_WINDOW_SECS: i64 = 60;

/// Deliver one notification to a member over Web Push — but only when the
/// member has **no live WebSocket** (they were not seen within the live
/// window), so an online member is not double-notified. Spawned so a slow push
/// service never blocks routing. A `410 Gone`/`404` prunes the dead
/// subscription. Any other send failure is written to the web push outbox and
/// retried by [`crate::web_push_worker`]. Extracted so a test can await it
/// directly. `pub` for the e2e.
pub async fn deliver_notification_web_push(
    state: &AppState,
    member_id: MemberId,
    kind: EventKind,
    source_log_id: i64,
) {
    let Some(sender) = state.web_push.clone() else {
        // No VAPID sender is attached. The tested reason is `vapid_unset`
        // when MAIDAN_VAPID_* is absent; invalid material is the same skip.
        crate::metrics::record_web_push_delivered("skipped_vapid_unset");
        return;
    };
    if crate::suspension::member_held_back(state, member_id).await {
        crate::metrics::record_web_push_delivered("skipped_suspended");
        return;
    }
    // The hard allowance cutoff: an open sign-up workspace past its
    // deliveries allowance gets no pushes. The notification itself is kept.
    if crate::usage_meters::member_cut_off(state, member_id, maidan_types::UsageMeter::Deliveries)
        .await
    {
        crate::metrics::record_web_push_delivered("skipped_over_allowance");
        return;
    }
    // Presence gate: skip when the member is currently connected (seen within the
    // live window). Fail-open (a read error → send): a duplicate push to an online
    // member is harmless; dropping one to an offline member defeats the feature.
    match state.store.get_member_last_seen(member_id).await {
        Ok(Some(last_seen)) => {
            let idle = chrono::Utc::now().signed_duration_since(last_seen);
            if idle.num_seconds() < WEB_PUSH_LIVE_WINDOW_SECS {
                crate::metrics::record_web_push_delivered("skipped_present");
                return;
            }
        }
        Ok(None) => {} // never seen -> offline -> send
        Err(err) => {
            warn!(error = %err, "web push: last-seen lookup failed");
        }
    }
    let subs = match state.store.list_push_subscriptions(member_id).await {
        Ok(subs) if !subs.is_empty() => subs,
        Ok(_) => return, // no subscriptions -> nothing to send
        Err(err) => {
            warn!(error = %err, "web push: subscription lookup failed");
            return;
        }
    };
    let payload = serde_json::json!({
        "title": "Maidan",
        "body": format!("New notification ({})", kind.as_str()),
        "kind": kind.as_str(),
        "log_id": source_log_id,
    })
    .to_string();
    let trace = match state.store.get_stored_event(source_log_id).await {
        Ok(event) => event.trace,
        Err(_) => None,
    };
    maidan_store::trace::maybe_scope(trace, async {
        for sub in subs {
            match sender.send(&sub, payload.as_bytes()).await {
                Ok(()) => {
                    crate::metrics::record_web_push_delivered("sent");
                    crate::usage_meters::record_for_member(
                        state,
                        member_id,
                        maidan_types::UsageMeter::Deliveries,
                        1,
                    )
                    .await;
                }
                Err(err) if err.is_gone() => {
                    crate::metrics::record_web_push_delivered("pruned");
                    if let Err(e) = state
                        .store
                        .delete_push_subscription(member_id, sub.id)
                        .await
                    {
                        warn!(error = %e, "web push: pruning gone subscription failed");
                    }
                }
                Err(err) => {
                    warn!(error = %err, "web push: send failed; queueing retry");
                    crate::metrics::record_web_push_delivered("failed");
                    let queued = NewWebPushOutbox {
                        member_id,
                        subscription_id: sub.id,
                        payload: payload.clone(),
                        attempts: 1,
                        next_attempt_at: crate::web_push_worker::next_attempt_at(1),
                        last_error: err.to_string(),
                    };
                    match state.store.enqueue_web_push(queued).await {
                        Ok(_) => crate::metrics::record_web_push_delivered("queued"),
                        Err(e) => {
                            warn!(error = %e, "web push: queueing retry failed");
                        }
                    }
                }
            }
        }
    })
    .await;
}
