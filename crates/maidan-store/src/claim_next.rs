//! The thread `claim_next` hands a member, as one query that both backends and
//! both scopes (one channel, or a whole workspace) build.
//!
//! The rules live here once so the channel route and the workspace route cannot
//! drift: a filter added to one and forgotten in the other would hand out work
//! the other refuses. The workspace scope is the channel scope without its
//! channel predicate, and nothing else.
//!
//! The thread's own rules are [`crate::claimability`]'s, shared with the
//! queue counts. A thread is claimable when it is open and live, unheld or its lease lapsed,
//! every dependency is finished, the claimer holds every skill it requires, it
//! has no pending approval gate, it is neither parked unclaimable nor blocked,
//! the claimer is not frozen, the thread is not already over any budget
//! (tokens, usd, turns, or wall, counting the time a lapsed claim worked), and
//! its footprint overlaps no live claim and names no paused repository
//! ([`crate::footprints`]): a swarm claiming from one queue is never handed
//! two pieces of the same work. A claimer that serves one repository (a
//! worker whose checkout is that repository) can ask for work whose footprint
//! names it, or a review whose `repo` attribute does; any other thread without
//! a footprint is then never handed to it, so a change is not handed out
//! before it has declared what it touches. A claimer that serves one engine
//! can ask only for work routed to that engine; work routed to another
//! engine, or not routed at all, is never handed to it. A claimer that asks
//! for one kind (a change, a plan or a review) is handed only that kind, a
//! thread that never named its kind reading as a change: a review seat claims
//! reviews in its repository whatever engine wrote the change, and never the
//! changes themselves.
//! A thread that already has a stored result is finished work, so it is not
//! handed out again (#1499) unless it was moved back to `open` after that
//! result was produced: a reopen or a reviewer's request for changes is the
//! explicit re-queue. Without this, a finished task nobody closed is re-handed
//! the moment its claim lapses.
//! A review whose change was written by the claimer's model family is not
//! handed to it: neither when its usage evidence names that family
//! ([`crate::review_family::refused_to`]) nor after it released the review
//! with an `own_family` decline ([`crate::review_family::declined_by`]).
//! A thread is not handed back to a member whose last plain release of it was
//! empty ([`backed_off`]) until that release's hold runs out: a claimant that
//! cannot work (its provider has no balance, say) and lets go without a
//! message of its own, a checkpoint or a result is otherwise handed the same
//! thread at once, since the oldest work comes first and [`warm_for`] breaks
//! ties toward the last holder. The hold doubles with each empty release in a row, from
//! [`EMPTY_RELEASE_BACKOFF_SECS`] to [`EMPTY_RELEASE_BACKOFF_MAX_SECS`]; every
//! other member is handed the thread meanwhile, and unlike a decline it
//! expires, since a plain release may be transient. A usage report under the
//! claim takes one step off ([`release_hold_secs`]): a run stopped part way
//! reports its usage and should get its thread back at once, but a seat that
//! spends on a thread and lets go of it again with nothing to show (a model
//! whose every tool call was refused, say) was re-handed it every few minutes.
//! A member that released a claim saying it has no capacity is handed nothing
//! at all until the time it named ([`out_of_capacity`]); everyone else is still
//! handed the thread it let go of.
//! A thread whose attributes name a `preferred_claimant` goes to that member
//! first: until its `prefer_until`, no other member is handed it while that
//! member may take it ([`preferred_elsewhere`]), and among work of equal aged
//! priority that member is handed it first ([`preferred_rank`]). The turn
//! ends early when the member could not be handed the thread (the family
//! guard, a decline, a backoff, a freeze or a missing skill refuses it, it
//! cannot read the thread, or it is erased or deactivated), so a turn never
//! holds work for a member who cannot have it.
//! It goes only to a member who may read it:
//! the channel is in the member's workspace, a `__dm__` thread needs the member
//! in its DM or group DM, a private channel needs a `channel_members` row. The
//! read rule is `maidan_auth::authorize_thread`'s, in SQL
//! ([`crate::thread_access`]), and must agree with it. The channel route used to lean on the route's channel check alone, which
//! exempts the shared `__dm__` channel, so any member of a workspace could be
//! handed a DM thread between two others.

use chrono::{DateTime, Utc};
use maidan_types::{ChannelId, WorkspaceId, PREFER_MAX_SECS};

use crate::claimability::{self, ThreadSql};
use crate::error::StoreError;
use crate::thread_access::readable_thread;

/// Where `claim_next` looks for work.
#[derive(Debug, Clone, Copy)]
pub(crate) enum ClaimScope {
    Channel(ChannelId),
    Workspace(WorkspaceId),
}

impl ClaimScope {
    /// The id the scope's placeholder is bound to.
    pub(crate) fn id(self) -> uuid::Uuid {
        match self {
            Self::Channel(id) => id.0,
            Self::Workspace(id) => id.0,
        }
    }
}

/// The parts of the query each backend spells its own way.
pub(crate) struct ClaimSql<'a> {
    /// Placeholder bound to the claimer's member id.
    pub member: &'a str,
    /// Placeholder bound to [`ClaimScope::id`].
    pub scope: &'a str,
    /// Placeholder bound to [`maidan_types::DM_CHANNEL_NAME`].
    pub dm_channel: &'a str,
    /// The current time, compared with a lease deadline.
    pub now: &'a str,
    /// Whole hours the candidate `cand` has waited since it was created.
    pub hours_waiting: &'a str,
    /// Seconds a lapsed claim on `cand` worked, acknowledgement to deadline,
    /// or 0 when that claim was never acknowledged or the thread is free.
    pub lapsed_worked_secs: &'a str,
    /// Placeholder bound to the repository (`owner/name`, normalized) the
    /// claimer serves, or NULL for any work.
    pub repo: &'a str,
    /// Placeholder bound to the engine the claimer serves, or NULL for any
    /// work. A named engine takes only threads routed to it: a thread with
    /// no engine, or another engine, is not handed over.
    pub engine: &'a str,
    /// Placeholder bound to the kind of work the claimer takes (`change`,
    /// `plan` or `review`), or NULL for any kind. A thread with no attributes
    /// row is a change.
    pub kind: &'a str,
    /// Placeholder bound to the service lane the claimer runs in, or NULL
    /// for none. Lane is a tiebreak, never a filter: among threads of equal
    /// aged priority, a lane claimer is handed threads in its lane first, then
    /// unlaned ones, then other lanes; a claimer with no lane is handed
    /// unlaned threads first. Priority and wait still rank first, so an
    /// urgent thread is never held back by lane.
    pub lane: &'a str,
    /// True when transition `tr` moved `cand` to `open` at or after its
    /// result `r` was produced. Each backend compares the two times its own
    /// way, since SQLite stores them as text.
    pub requeued_after_result: &'a str,
    /// Placeholder bound to the app's `now` less [`WARM_HOLD_SECS`].
    pub warm_hold_since: &'a str,
    /// Placeholder bound to the app's `now` less [`WARM_TTL_SECS`].
    pub warm_ttl_since: &'a str,
    /// True when the time in column `{col}` is after the time `{t}`. Each
    /// backend compares times its own way, since SQLite stores them as text
    /// in more than one format. Every age is measured against a cutoff the
    /// app computed from its own clock, never the database clock.
    pub later_than: &'a str,
    /// Placeholder bound to the app's `now`, compared with a member's
    /// `reclaim_after` ([`backed_off`]). Not [`Self::now`], which the boot
    /// grace sets back to keep every lease live: a backoff runs on the wall
    /// clock it was set by.
    pub clock: &'a str,
}

/// Threads aliased `cand` within the claimer's `repo`, routed to its
/// `engine` and of its `kind`, each placeholder NULL for any work. Queue depth applies the same
/// predicate, so a filtered depth's `ready` is what a claimer with the same
/// filters would be handed. A thread is within the repository when its
/// footprint names it. A review is also within it when its `repo` attribute
/// names it: a review reads and never writes, so it holds no footprint, and
/// the footprint rule guards against two claims colliding on files, which a
/// review cannot. Any other kind still needs its footprint, so a change is
/// never handed to a repository seat before it has declared what it touches.
/// A thread with no attributes row reads as a change, as everywhere else
/// attributes are read, so `kind = change` still finds work nobody described.
pub(crate) fn served_by(repo: &str, engine: &str, kind: &str) -> String {
    format!(
        "({repo} IS NULL OR EXISTS (
               SELECT 1 FROM maidan_thread_footprints rf
               WHERE rf.thread_id = cand.id AND rf.repo = {repo}
           ) OR EXISTS (
               SELECT 1 FROM maidan_thread_attributes ra
               WHERE ra.thread_id = cand.id AND ra.kind = 'review'
                 AND ra.repo = {repo}
           ))
           AND ({engine} IS NULL OR EXISTS (
               SELECT 1 FROM maidan_thread_attributes a
               WHERE a.thread_id = cand.id AND a.engine = {engine}
           ))
           AND ({kind} IS NULL OR COALESCE((
               SELECT k.kind FROM maidan_thread_attributes k
               WHERE k.thread_id = cand.id
           ), 'change') = {kind})"
    )
}

/// `SELECT {columns}` of the one thread `claim_next` would give the claimer in
/// `scope`: the highest priority aged by its wait, then one [`warm_for`] the
/// claimer, then the oldest. The
/// candidate thread is aliased `cand` and its channel `ch`; the caller appends
/// any row lock.
pub(crate) fn candidate_select(scope: ClaimScope, columns: &str, sql: &ClaimSql<'_>) -> String {
    let ClaimSql {
        member,
        scope: scope_id,
        dm_channel,
        now,
        hours_waiting,
        lapsed_worked_secs,
        repo,
        engine,
        kind,
        lane,
        requeued_after_result,
        warm_hold_since,
        warm_ttl_since,
        later_than,
        clock,
    } = sql;
    let in_scope = match scope {
        ClaimScope::Channel(_) => format!("cand.channel_id = {scope_id}"),
        ClaimScope::Workspace(_) => format!("ch.workspace_id = {scope_id}"),
    };
    let readable = readable_by(member, dm_channel);
    let preferred = preferred_rank(member, clock, later_than);
    let warm = warm_for(member);
    let warming = sibling_warming(now, warm_hold_since, warm_ttl_since, later_than);
    let takes = takes(member, clock, later_than, dm_channel);
    let claimable = claimability::claimable(&ThreadSql {
        now,
        lapsed_worked_secs,
        requeued_after_result,
    });
    let lane_rank = lane_rank(lane);
    let served = served_by(repo, engine, kind);
    format!(
        "SELECT {columns} FROM maidan_threads cand
         JOIN maidan_channels ch ON ch.id = cand.channel_id
         LEFT JOIN maidan_thread_priorities p ON p.thread_id = cand.id
         WHERE {in_scope} AND {claimable}
           AND {takes}
           AND {served}
           AND {readable}
           AND NOT {warming}
         ORDER BY (COALESCE(p.priority, 0) + {hours_waiting}) DESC,
                  {preferred} DESC, {warm} DESC, {lane_rank} ASC, cand.created_at ASC, cand.id ASC
         LIMIT 1"
    )
}

/// True when `cand` is work `member` may be handed at all: [`may_take`], and
/// the thread is not [`preferred_elsewhere`]. `claim_next` applies it, and a
/// workspace queue count read for a claimer ([`maidan_types::QueueClaimer`])
/// applies the same clause, so that count's `ready` is what `claim_next`
/// would hand the claimer.
pub(crate) fn takes(member: &str, clock: &str, later_than: &str, dm_channel: &str) -> String {
    let may = may_take(member, clock, later_than);
    let elsewhere = preferred_elsewhere(member, clock, later_than, dm_channel);
    format!("({may} AND NOT {elsewhere})")
}

/// True when `cand` is held for another member's turn: its attributes name a
/// `preferred_claimant` other than `member`, the turn has not ended at
/// `clock` (`prefer_until`, compared by `later_than`), and that member could
/// be handed the thread now: it [`may_take`] it, may read it
/// ([`readable_by`]), and can still sign in (not erased, not deactivated by
/// SCIM, the rule a token check applies). A preferred member who cannot (the
/// family guard, a decline, a backoff, a freeze or a missing skill refuses
/// it, it left the private channel or the DM, or it is gone) holds nothing,
/// so its turn never keeps work from everyone. One at its WIP limit keeps its
/// turn: it is busy, not refused, and the turn's end bounds the wait.
pub(crate) fn preferred_elsewhere(
    member: &str,
    clock: &str,
    later_than: &str,
    dm_channel: &str,
) -> String {
    let live = later_than
        .replace("{col}", "pa.prefer_until")
        .replace("{t}", clock);
    let theirs = may_take("pa.preferred_claimant", clock, later_than);
    let reads = readable_by("pa.preferred_claimant", dm_channel);
    format!(
        "EXISTS (SELECT 1 FROM maidan_thread_attributes pa
                 WHERE pa.thread_id = cand.id AND pa.preferred_claimant IS NOT NULL
                   AND pa.preferred_claimant <> {member} AND {live} AND {theirs}
                   AND {reads}
                   AND EXISTS (
                       SELECT 1 FROM maidan_members pm
                       WHERE pm.id = pa.preferred_claimant AND pm.tombstoned_at IS NULL
                         AND NOT EXISTS (
                             SELECT 1 FROM maidan_scim_users pu
                             WHERE pu.member_id = pm.id AND NOT pu.active
                         )
                   ))"
    )
}

/// 1 when `cand`'s preferred claimant is `member` and its turn has not ended
/// at `clock`, else 0: among work of equal aged priority the member is handed
/// the thread kept for it first, rather than older work anyone may take.
pub(crate) fn preferred_rank(member: &str, clock: &str, later_than: &str) -> String {
    let live = later_than
        .replace("{col}", "pr.prefer_until")
        .replace("{t}", clock);
    format!(
        "(CASE WHEN EXISTS (
             SELECT 1 FROM maidan_thread_attributes pr
             WHERE pr.thread_id = cand.id AND pr.preferred_claimant = {member} AND {live}
         ) THEN 1 ELSE 0 END)"
    )
}

/// How far past [`PREFER_MAX_SECS`] a `prefer_until` may still be set: the
/// producer computes it from its own clock, which may run ahead of the
/// server's.
pub(crate) const PREFER_CLOCK_SLACK_SECS: i64 = 60;

/// Refuse a `prefer_until` more than [`PREFER_MAX_SECS`] (and
/// [`PREFER_CLOCK_SLACK_SECS`]) after `now`. One already past is accepted: it
/// holds nothing back, and a client restating the attributes it read must not
/// be refused for it.
pub(crate) fn refuse_far_preference(
    until: DateTime<Utc>,
    now: DateTime<Utc>,
) -> Result<(), StoreError> {
    if until - now > chrono::Duration::seconds(PREFER_MAX_SECS + PREFER_CLOCK_SLACK_SECS) {
        return Err(StoreError::InvalidInput(format!(
            "prefer_until is at most {PREFER_MAX_SECS} seconds from now: a preferred claimant's turn is short"
        )));
    }
    Ok(())
}

/// True when `member` may be handed `cand` at all, whoever else it is kept
/// for: it has every skill the thread requires, is not frozen, is not
/// [`out_of_capacity`], is not of the model family that wrote the change a
/// review reviews, has not declined it, and is not [`backed_off`] from it at
/// `clock`
/// (compared by `later_than`, as [`ClaimSql`] spells both). `member` is any
/// SQL naming a member id, so [`preferred_elsewhere`] asks it of the
/// preferred claimant.
pub(crate) fn may_take(member: &str, clock: &str, later_than: &str) -> String {
    let refused = crate::review_family::refused_to(member);
    let declined = crate::review_family::declined_by(member);
    let backed_off = backed_off(member, clock, later_than);
    let out_of_capacity = out_of_capacity(member, clock, later_than);
    format!(
        "(NOT EXISTS (
               SELECT 1 FROM maidan_thread_required_skills trs
               WHERE trs.thread_id = cand.id
                 AND NOT EXISTS (
                     SELECT 1 FROM maidan_member_skills ms
                     WHERE ms.member_id = {member} AND ms.skill = trs.skill
                 )
           )
           AND NOT EXISTS (
               SELECT 1 FROM maidan_member_freezes f WHERE f.member_id = {member}
           )
           AND NOT {refused}
           AND NOT {out_of_capacity}
           AND NOT {declined}
           AND NOT {backed_off})"
    )
}

/// True when `member` released a claim saying it has no capacity
/// ([`maidan_types::ClaimDecline::NoCapacity`]) until a time still ahead of
/// `clock`. It names no thread: a claimant whose quota ran out can work none
/// of them, so handing it the next one only moves the same release along the
/// queue. Read by `claim_next`, and by a queue count for that member as its
/// claimer; a direct claim or assign is the caller's explicit choice, and the
/// member's own direct claim ends the hold.
pub(crate) fn out_of_capacity(member: &str, clock: &str, later_than: &str) -> String {
    let still_out = later_than
        .replace("{col}", "oc.no_capacity_until")
        .replace("{t}", clock);
    format!(
        "EXISTS (SELECT 1 FROM maidan_members oc
                 WHERE oc.id = {member} AND oc.no_capacity_until IS NOT NULL
                   AND {still_out})"
    )
}

/// The first hold after an empty release: long enough that a claimant which
/// cannot work stops cycling one thread every few minutes, short enough that
/// a transient failure costs little.
pub(crate) const EMPTY_RELEASE_BACKOFF_SECS: i64 = 300;

/// The longest hold, however many empty releases in a row: a claimant that
/// was broken for a day is handed the thread again within hours of its fix.
pub(crate) const EMPTY_RELEASE_BACKOFF_MAX_SECS: i64 = 21_600;

/// How far before a claim's `claimed_at` a release still counts the member's
/// message or a stored result as progress in its hold. Postgres stamps both
/// with its own clock and the claim with the app's, and a skew between the
/// two must not read a working hold as empty. A minute, as the database's
/// clock can drift that far from a container host's; reading a message from
/// just before the claim as progress costs at most one skipped backoff.
pub(crate) const HOLD_CLOCK_SLACK_SECS: i64 = 60;

/// Seconds `claim_next` holds a thread back from a member after its
/// `empty_releases`-th empty release of it in a row: [`EMPTY_RELEASE_BACKOFF_SECS`]
/// for the first, doubling with each one after, at most
/// [`EMPTY_RELEASE_BACKOFF_MAX_SECS`]. The release path computes
/// `reclaim_after` with it, so the claim query only compares two times.
pub(crate) fn empty_release_backoff_secs(empty_releases: i64) -> i64 {
    // Sixteen doublings are far past the cap, and keep the shift in range
    // however long the run of empty releases grows.
    let doublings = empty_releases.saturating_sub(1).clamp(0, 16);
    (EMPTY_RELEASE_BACKOFF_SECS << doublings).min(EMPTY_RELEASE_BACKOFF_MAX_SECS)
}

/// The hold, in seconds, after the `empty_releases`-th release in a row whose
/// hold showed no message of the member's own, no checkpoint and no result;
/// `used` when the member reported usage under that claim that shows work
/// (tokens, turns or cost: a report of nothing is no usage). Usage takes one step off, so the
/// first such release in a row that reported usage holds nothing (a run that
/// was stopped part way picks its thread up again), and the second holds as
/// a first empty release does. `None` holds nothing.
pub(crate) fn release_hold_secs(empty_releases: i64, used: bool) -> Option<i64> {
    let steps = if used {
        empty_releases.saturating_sub(1)
    } else {
        empty_releases
    };
    (steps >= 1).then(|| empty_release_backoff_secs(steps))
}

/// True when `member`'s last plain release of `cand` was empty and its hold
/// has not run out at `clock`. An empty release is a plain `release_claim`
/// (no decline) in whose hold the member posted no message of its own, left no
/// checkpoint and stored no result; the release path sets `reclaim_after`
/// ([`release_hold_secs`]) and a release that showed one of them clears it. A restart's release of every claim, a lapse, and a decline
/// leave it as it was. Only `claim_next` reads
/// it, and a queue count read for that member as its claimer: everyone else
/// is still handed the thread, and a direct claim or assign is the caller's
/// explicit choice.
pub(crate) fn backed_off(member: &str, clock: &str, later_than: &str) -> String {
    let holding = later_than
        .replace("{col}", "bo.reclaim_after")
        .replace("{t}", clock);
    format!(
        "EXISTS (SELECT 1 FROM maidan_thread_workers bo
                 WHERE bo.thread_id = cand.id AND bo.member_id = {member}
                   AND bo.reclaim_after IS NOT NULL AND {holding})"
    )
}

/// 1 when `member` was the last to hold `cand`, else 0 (Context Economics
/// C6). The agent that last held a thread most likely still has its prompt
/// prefix cached, so a re-queued thread (changes requested, or a lapsed
/// claim) goes back to it ahead of older work of the same aged priority.
/// Only a tiebreak: it never outranks priority or waiting, and never
/// withholds a thread from anyone else.
pub(crate) fn warm_for(member: &str) -> String {
    format!(
        "(CASE WHEN EXISTS (
             SELECT 1 FROM maidan_thread_workers w
             WHERE w.thread_id = cand.id AND w.member_id = {member}
               AND w.last_held_seq = (
                   SELECT MAX(w2.last_held_seq) FROM maidan_thread_workers w2
                   WHERE w2.thread_id = cand.id)
         ) THEN 1 ELSE 0 END)"
    )
}

/// How long a sibling's first claim holds the others back, at most, waiting
/// for its first usage report. Past this the siblings fan out anyway, so a
/// stalled or silent first claimer never starves the group.
pub(crate) const WARM_HOLD_SECS: i64 = 120;

/// How long a sibling's usage report keeps the group's prefix warm: the
/// 5-minute cache TTL. Within it, siblings fan out without waiting again.
pub(crate) const WARM_TTL_SECS: i64 = 300;

/// True when `cand` should wait for a sibling to warm the prefix the group
/// shares (Context Economics C5: warm, then fan out). Only siblings that truly
/// share a prefix count (see [`shares_prefix`]), so plan, review and manual
/// sub-threads of one parent are never held back. One sibling is handed out
/// first; the rest wait while it is held on a live claim taken in the last
/// [`WARM_HOLD_SECS`] that has reported no usage yet, unless some sibling
/// reported usage within [`WARM_TTL_SECS`]. The first usage report means the
/// provider has written the shared prefix, so the rest read it instead of
/// each writing it cold.
pub(crate) fn sibling_warming(
    now: &str,
    hold_since: &str,
    ttl_since: &str,
    later_than: &str,
) -> String {
    let claimed_recently = later_than
        .replace("{col}", "sib.claimed_at")
        .replace("{t}", hold_since);
    let used_recently = later_than
        .replace("{col}", "u.accepted_at")
        .replace("{t}", ttl_since);
    let held_shares = shares_prefix("sib");
    let used_shares = shares_prefix("usib");
    format!(
        "(cand.parent_thread_id IS NOT NULL
          AND EXISTS (
              SELECT 1 FROM maidan_threads sib
              WHERE sib.parent_thread_id = cand.parent_thread_id
                AND sib.id <> cand.id
                AND {held_shares}
                AND sib.assignee_id IS NOT NULL
                AND sib.claim_lease_id IS NOT NULL
                AND (sib.assignment_expires_at IS NULL OR sib.assignment_expires_at >= {now})
                AND sib.claimed_at IS NOT NULL
                AND {claimed_recently}
                AND NOT EXISTS (
                    SELECT 1 FROM maidan_usage_ledger u
                    WHERE u.thread_id = sib.id AND u.claim_lease_id = sib.claim_lease_id
                )
          )
          AND NOT EXISTS (
              SELECT 1 FROM maidan_usage_ledger u
              JOIN maidan_threads usib ON usib.id = u.thread_id
              WHERE usib.parent_thread_id = cand.parent_thread_id
                AND {used_shares}
                AND {used_recently}
          ))"
    )
}

/// True when sibling `{sib}` shares `cand`'s prompt prefix: both are children
/// of one recipe run (built from one spec, so one shared preamble), or the two
/// have the same task fingerprint (an identical brief and inputs).
fn shares_prefix(sib: &str) -> String {
    format!(
        "(EXISTS (
              SELECT 1 FROM maidan_recipe_run_children rc
              JOIN maidan_recipe_run_children rs ON rs.run_id = rc.run_id
              WHERE rc.thread_id = cand.id AND rs.thread_id = {sib}.id
          )
          OR EXISTS (
              SELECT 1 FROM maidan_task_fingerprints fc
              JOIN maidan_task_fingerprints fs
                ON fs.workspace_id = fc.workspace_id AND fs.fingerprint = fc.fingerprint
              WHERE fc.thread_id = cand.id AND fs.thread_id = {sib}.id
          ))"
    )
}

/// True when `member` may read `cand`: [`readable_thread`], the one SQL form
/// of the thread read rule, with the workspace read from the member's own row
/// rather than trusted from the caller, so a scope naming another tenant finds
/// nothing. The queue counts filter with it too, so a count and a claim agree
/// on whose work a thread is.
pub(crate) fn readable_by(member: &str, dm_channel: &str) -> String {
    let own_workspace = format!(
        "(SELECT claimer.workspace_id FROM maidan_members claimer WHERE claimer.id = {member})"
    );
    readable_thread("cand.id", &own_workspace, member, dm_channel)
}

/// 0 for a thread in the claimer's `lane` (an unlaned thread when the claimer
/// has none), 1 for an unlaned thread under a lane claimer, 2 for any other
/// lane: the tiebreak after aged priority, so lane routes without reserving
/// and without overriding priority.
fn lane_rank(lane: &str) -> String {
    let cand_lane =
        "(SELECT la.lane FROM maidan_thread_attributes la WHERE la.thread_id = cand.id)";
    format!(
        "CASE WHEN COALESCE({cand_lane}, '') = COALESCE({lane}, '') THEN 0 \
         WHEN {cand_lane} IS NULL THEN 1 ELSE 2 END"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_empty_release_hold_doubles_from_five_minutes_to_six_hours() {
        assert_eq!(empty_release_backoff_secs(1), 300);
        assert_eq!(empty_release_backoff_secs(2), 600);
        assert_eq!(empty_release_backoff_secs(3), 1_200);
        assert_eq!(empty_release_backoff_secs(7), 19_200);
        assert_eq!(
            empty_release_backoff_secs(8),
            EMPTY_RELEASE_BACKOFF_MAX_SECS
        );
        assert_eq!(
            empty_release_backoff_secs(i64::MAX),
            EMPTY_RELEASE_BACKOFF_MAX_SECS
        );
    }

    #[test]
    fn a_usage_report_takes_one_step_off_the_hold() {
        assert_eq!(release_hold_secs(1, false), Some(300));
        assert_eq!(release_hold_secs(1, true), None);
        assert_eq!(release_hold_secs(2, true), Some(300));
        assert_eq!(release_hold_secs(2, false), Some(600));
        assert_eq!(release_hold_secs(3, true), Some(600));
        assert_eq!(
            release_hold_secs(i64::MAX, true),
            Some(EMPTY_RELEASE_BACKOFF_MAX_SECS)
        );
    }

    #[test]
    fn a_count_below_one_still_holds_for_the_first_step() {
        assert_eq!(empty_release_backoff_secs(0), EMPTY_RELEASE_BACKOFF_SECS);
        assert_eq!(empty_release_backoff_secs(-4), EMPTY_RELEASE_BACKOFF_SECS);
    }

    #[test]
    fn a_preferred_turn_ends_within_the_hour() {
        let now: DateTime<Utc> = "2026-12-14T15:00:00Z".parse().unwrap();
        let ahead = |secs: i64| now + chrono::Duration::seconds(secs);
        assert!(refuse_far_preference(ahead(900), now).is_ok());
        assert!(
            refuse_far_preference(ahead(PREFER_MAX_SECS + PREFER_CLOCK_SLACK_SECS), now).is_ok()
        );
        assert!(refuse_far_preference(ahead(-60), now).is_ok());
        let err = refuse_far_preference(ahead(PREFER_MAX_SECS + PREFER_CLOCK_SLACK_SECS + 1), now)
            .unwrap_err();
        assert!(err.to_string().contains("prefer_until"), "{err}");
    }
}
