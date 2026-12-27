//! A task whose claims keep failing stops being offered, and a person is asked
//! about it once, on both backends.
//!
//! A task that killed its worker, or that every worker handed straight back,
//! went round the queue forever, and each round cost a run. Five failures in a
//! row now hold it: a lapse, a release with nothing to show and a decline as
//! unworkable all count, and a claim that left something behind starts the
//! count again. `claim_next` and the queue counts agree the moment the limit is
//! reached, one gate opens however many callers ask at once, and only the
//! answer to it puts the task back or parks it.

use std::time::Duration as StdDuration;

use chrono::{Duration, Utc};
use maidan_fsm::ThreadAction;
use maidan_store::{prelude::*, run_postgres_migrations, run_sqlite_migrations, StoreError};
use maidan_types::*;
use sqlx::postgres::PgPoolOptions;
use sqlx::Row;
use testcontainers::{runners::AsyncRunner, ImageExt};
use testcontainers_modules::postgres::Postgres;

/// The raw pool, to read the count and to move a lease into the past.
enum Pool {
    Sqlite(sqlx::SqlitePool),
    Postgres(sqlx::PgPool),
}

impl Pool {
    async fn failed(&self, thread: ThreadId) -> i64 {
        const SQL: &str =
            "SELECT CAST(failed_claims AS BIGINT) AS n FROM maidan_threads WHERE id = $1";
        match self {
            Pool::Sqlite(p) => sqlx::query(SQL)
                .bind(thread.0)
                .fetch_one(p)
                .await
                .expect("count")
                .get("n"),
            Pool::Postgres(p) => sqlx::query(SQL)
                .bind(thread.0)
                .fetch_one(p)
                .await
                .expect("count")
                .get("n"),
        }
    }

    /// Let the lease on `thread` lapse, as time would, with no reaper by.
    async fn lapse(&self, thread: ThreadId) {
        const SQL: &str = "UPDATE maidan_threads SET assignment_expires_at = $1 WHERE id = $2";
        let past = Utc::now() - Duration::minutes(1);
        match self {
            Pool::Sqlite(p) => {
                sqlx::query(SQL)
                    .bind(past.to_rfc3339())
                    .bind(thread.0)
                    .execute(p)
                    .await
                    .expect("lapse");
            }
            Pool::Postgres(p) => {
                sqlx::query(SQL)
                    .bind(past)
                    .bind(thread.0)
                    .execute(p)
                    .await
                    .expect("lapse");
            }
        }
    }
}

struct Room {
    ws: WorkspaceId,
    channel: ChannelId,
    a: MemberId,
    b: MemberId,
    person: MemberId,
}

async fn room(store: &dyn Store, name: &str) -> Room {
    let ws = store
        .create_workspace(NewWorkspace { name: name.into() })
        .await
        .expect("workspace")
        .id;
    let channel = store
        .create_channel(NewChannel {
            workspace_id: ws,
            name: "queue".into(),
            topic: None,
            private: false,
        })
        .await
        .expect("channel")
        .id;
    let mut members = Vec::new();
    for (handle, kind) in [
        ("a", MemberKind::Agent),
        ("b", MemberKind::Agent),
        ("person", MemberKind::Human),
    ] {
        members.push(
            store
                .create_member(NewMember {
                    workspace_id: ws,
                    handle: handle.into(),
                    display_name: None,
                    kind,
                })
                .await
                .expect("member")
                .id,
        );
    }
    Room {
        ws,
        channel,
        a: members[0],
        b: members[1],
        person: members[2],
    }
}

async fn task(store: &dyn Store, r: &Room, title: &str) -> ThreadId {
    store
        .create_thread(NewThread {
            channel_id: r.channel,
            parent_thread_id: None,
            title: Some(title.into()),
            description: None,
            created_by: Some(r.person),
        })
        .await
        .expect("thread")
        .id
}

async fn next(store: &dyn Store, r: &Room, member: MemberId) -> Option<Thread> {
    store
        .claim_next_thread_with_event(r.channel, member, Some(600), None, None, None, None)
        .await
        .expect("claim next")
        .0
}

/// `member` claims `thread` by name: `claim_next` would hold it back from a
/// member that just let it go.
async fn take(store: &dyn Store, thread: ThreadId, member: MemberId) -> ClaimLeaseId {
    let (won, _) = store
        .claim_thread_with_event(thread, member)
        .await
        .expect("claim");
    assert!(won.claimed);
    won.thread.claim_lease_id.expect("a token")
}

async fn let_go(
    store: &dyn Store,
    thread: ThreadId,
    member: MemberId,
    lease: ClaimLeaseId,
    decline: Option<ClaimDecline>,
) {
    store
        .release_claim_with_event(thread, member, lease, decline)
        .await
        .expect("release");
}

/// Reap whatever lapses within the hour, as the reaper would when it came.
async fn reap(store: &dyn Store) -> Vec<StoredEvent> {
    store
        .reap_expired_claims(Utc::now() + Duration::hours(1), 100)
        .await
        .expect("reap")
}

/// `b` takes the task off the queue and dies `times` times.
async fn die(store: &dyn Store, r: &Room, thread: ThreadId, times: usize) {
    for n in 0..times {
        let taken = next(store, r, r.b).await;
        assert_eq!(taken.map(|t| t.id), Some(thread), "round {n} is offered");
        assert_eq!(reap(store).await.len(), 1);
    }
}

async fn say(store: &dyn Store, thread: ThreadId, who: MemberId) {
    store
        .post_message(NewMessage {
            thread_id: thread,
            author_id: who,
            body: "it needs the staging key first".into(),
            metadata: serde_json::json!({}),
            content: None,
        })
        .await
        .expect("message");
}

async fn depth(store: &dyn Store, r: &Room) -> QueueDepth {
    store
        .channel_queue_depth(r.channel, r.b)
        .await
        .expect("depth")
}

async fn ask(store: &dyn Store) -> Vec<StoredEvent> {
    store.open_failed_claim_gates(100).await.expect("ask")
}

async fn gates(store: &dyn Store, r: &Room) -> Vec<ApprovalGate> {
    store
        .list_pending_approval_gates(r.ws, r.person, 100)
        .await
        .expect("gates")
}

/// The one gate a run of failures opened.
async fn the_gate(store: &dyn Store, r: &Room) -> ApprovalGate {
    assert_eq!(ask(store).await.len(), 1);
    let mut open = gates(store, r).await;
    assert_eq!(open.len(), 1);
    open.remove(0)
}

async fn answer(store: &dyn Store, gate: &ApprovalGate, by: MemberId, state: ApprovalGateState) {
    store
        .resolve_approval_gate(gate.id, by, state, None)
        .await
        .expect("answer")
        .expect("it was pending");
}

/// Naming a held task gets round nothing: neither a claim of it nor an
/// assignment is taken.
async fn cannot_be_named(store: &dyn Store, r: &Room, thread: ThreadId) {
    let claim = store.claim_thread_with_event(thread, r.a).await.err();
    let assign = store
        .assign_thread_with_event(thread, r.a, r.person, None)
        .await
        .err();
    for refused in [claim, assign] {
        let refused = refused.expect("refused");
        assert!(
            matches!(&refused, StoreError::Conflict(why) if why == FAILED_CLAIMS_CLAIM_REFUSAL),
            "{refused:?}"
        );
    }
}

/// Every way a claim comes to nothing counts, whoever held it, and the fifth
/// takes the task off the queue and asks a person, once.
async fn the_fifth_failure_holds_the_task_and_asks_once(store: &dyn Store, pool: &Pool) {
    let r = room(store, "limit").await;
    let thread = task(store, &r, "it kills its worker").await;
    die(store, &r, thread, 2).await;
    let lease = take(store, thread, r.a).await;
    let_go(store, thread, r.a, lease, None).await;
    let lease = take(store, thread, r.a).await;
    let_go(store, thread, r.a, lease, Some(ClaimDecline::Unworkable)).await;
    assert_eq!(pool.failed(thread).await, 4);
    assert_eq!(depth(store, &r).await.ready, 1, "four are not enough");
    assert!(ask(store).await.is_empty(), "nor worth asking about");

    die(store, &r, thread, 1).await;
    let counted = depth(store, &r).await;
    assert_eq!((counted.ready, counted.unclaimable), (0, 1));
    assert!(next(store, &r, r.b).await.is_none(), "not offered again");
    cannot_be_named(store, &r, thread).await;

    let asked = ask(store).await;
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].kind, EventKind::ApprovalRequested);
    assert_eq!(asked[0].thread_id, Some(thread));
    assert!(ask(store).await.is_empty(), "asked once");
    let gate = &gates(store, &r).await[0];
    assert_eq!(gate.kind, ApprovalGateKind::FailedClaims);
    assert_eq!(gate.thread_id, Some(thread));
    assert_eq!(gate.requested_by, r.b, "put down to whoever held it last");
    assert!(
        gate.prompt.starts_with("The last 5 claims of this task"),
        "{}",
        gate.prompt
    );
}

/// Accepting offers the task again with a full set of attempts, and to every
/// seat: one that declined it as unworkable and one an empty release backed
/// off are offered it too, or a small swarm would never see it again.
async fn an_accepted_task_gets_a_full_set_of_attempts(store: &dyn Store, pool: &Pool) {
    let r = room(store, "accept").await;
    let thread = task(store, &r, "again").await;
    die(store, &r, thread, 3).await;
    let lease = take(store, thread, r.a).await;
    let_go(store, thread, r.a, lease, Some(ClaimDecline::Unworkable)).await;
    let lease = take(store, thread, r.b).await;
    let_go(store, thread, r.b, lease, None).await;
    let gate = the_gate(store, &r).await;
    answer(store, &gate, r.person, ApprovalGateState::Accepted).await;
    assert_eq!(pool.failed(thread).await, 0);
    assert_eq!(next(store, &r, r.a).await.map(|t| t.id), Some(thread));
    assert_eq!(reap(store).await.len(), 1);
    die(store, &r, thread, 4).await;
    assert!(next(store, &r, r.b).await.is_none());
    assert_eq!(ask(store).await.len(), 1, "a second run asks again");
}

/// Declining, and cancelling, park the task with a reason of its own; an
/// operator who unparks it gives it a full set of attempts too.
async fn a_declined_task_stays_off_the_queue(store: &dyn Store) {
    for state in [ApprovalGateState::Declined, ApprovalGateState::Cancelled] {
        let r = room(store, state.as_str()).await;
        let thread = task(store, &r, "no more").await;
        die(store, &r, thread, 5).await;
        let gate = the_gate(store, &r).await;
        answer(store, &gate, r.person, state).await;
        let parked = store
            .get_thread_unclaimable(thread)
            .await
            .expect("read park")
            .expect("parked");
        assert_eq!(parked.reason, FAILED_CLAIMS_HELD_REASON);
        assert_eq!(parked.marked_by, r.person);
        assert!(next(store, &r, r.b).await.is_none());
        cannot_be_named(store, &r, thread).await;
        assert!(ask(store).await.is_empty(), "the answer stands");

        assert!(store.mark_thread_claimable(thread).await.expect("unpark"));
        die(store, &r, thread, 1).await;
    }
}

/// A claimer cannot take the last lapsed claim over before the reaper has
/// ended it, or the task would get one attempt more than the limit.
async fn the_last_lapse_is_not_taken_over(store: &dyn Store, pool: &Pool) {
    let r = room(store, "takeover").await;
    let thread = task(store, &r, "raced").await;
    for held in 1..=4 {
        assert!(next(store, &r, r.b).await.is_some(), "attempt {held}");
        assert_eq!(pool.failed(thread).await, held - 1, "the takeover counts");
        pool.lapse(thread).await;
    }
    assert!(next(store, &r, r.a).await.is_some(), "the fifth attempt");
    assert_eq!(pool.failed(thread).await, 4);
    pool.lapse(thread).await;
    assert!(next(store, &r, r.b).await.is_none(), "there is no sixth");
    let counted = depth(store, &r).await;
    assert_eq!((counted.ready, counted.unclaimable), (0, 1));
    cannot_be_named(store, &r, thread).await;
    assert!(ask(store).await.is_empty(), "the claim has not ended yet");
    assert_eq!(reap(store).await.len(), 1);
    assert_eq!(the_gate(store, &r).await.requested_by, r.a);
}

/// A change of state forgets the failures, but the person who was asked still
/// has to answer before anyone takes the task.
async fn a_change_of_state_answers_no_gate(store: &dyn Store, pool: &Pool) {
    let r = room(store, "asked").await;
    let thread = task(store, &r, "moved").await;
    die(store, &r, thread, 5).await;
    let gate = the_gate(store, &r).await;
    for step in [ThreadAction::StartReview, ThreadAction::RequestChanges] {
        store
            .transition_thread_with_event(thread, r.a, step)
            .await
            .expect("moved");
    }
    assert_eq!(pool.failed(thread).await, 0);
    assert!(next(store, &r, r.a).await.is_none());
    cannot_be_named(store, &r, thread).await;
    answer(store, &gate, r.person, ApprovalGateState::Accepted).await;
    take(store, thread, r.a).await;
}

/// A release with something to show, and any change of the task's state, start
/// the count again: the failures were not in a row.
async fn progress_starts_the_count_again(store: &dyn Store, pool: &Pool) {
    let r = room(store, "progress").await;
    let thread = task(store, &r, "long").await;
    die(store, &r, thread, 4).await;
    let lease = take(store, thread, r.a).await;
    say(store, thread, r.a).await;
    let_go(store, thread, r.a, lease, None).await;
    assert_eq!(pool.failed(thread).await, 0);

    die(store, &r, thread, 4).await;
    let held = next(store, &r, r.b).await.expect("the fifth");
    store
        .transition_thread_with_event(thread, r.b, ThreadAction::StartReview)
        .await
        .expect("to review");
    assert_eq!(pool.failed(thread).await, 0);
    // The claim is still held, and lapses in review: its work was handed over.
    assert_eq!(held.id, thread);
    assert_eq!(reap(store).await.len(), 1);
    assert_eq!(pool.failed(thread).await, 0);
}

/// Saying "not now" is not a failure of the task: a member out of capacity and
/// a member restarting leave the count as it was.
async fn letting_go_for_the_members_own_sake_counts_nothing(store: &dyn Store, pool: &Pool) {
    let r = room(store, "own sake").await;
    let thread = task(store, &r, "patient").await;
    die(store, &r, thread, 2).await;
    for _ in 0..5 {
        let lease = take(store, thread, r.a).await;
        let out = Some(ClaimDecline::NoCapacity { until: None });
        let_go(store, thread, r.a, lease, out).await;
        assert!(next(store, &r, r.b).await.is_some());
        let restarted = store
            .release_member_claims_with_events(r.ws, r.b, None)
            .await
            .expect("restart");
        assert_eq!(restarted.len(), 1);
    }
    assert_eq!(pool.failed(thread).await, 2, "neither more nor fewer");
}

/// A task an operator parked is not asked about until it is unparked: they
/// have acted on it already.
async fn a_parked_task_is_not_asked_about(store: &dyn Store) {
    let r = room(store, "parked").await;
    let thread = task(store, &r, "set aside").await;
    die(store, &r, thread, 5).await;
    store
        .mark_thread_unclaimable(thread, "later", r.person)
        .await
        .expect("park");
    assert!(ask(store).await.is_empty());
    store.mark_thread_claimable(thread).await.expect("unpark");
    assert_eq!(ask(store).await.len(), 1);
}

/// Replicas that ask at once open one gate for each task between them.
async fn asking_at_once_asks_once(store: &dyn Store) {
    let r = room(store, "replicas").await;
    const TASKS: usize = 6;
    for n in 0..TASKS {
        let thread = task(store, &r, &format!("t{n}")).await;
        die(store, &r, thread, 5).await;
    }
    let (a, b, c, d) = tokio::join!(ask(store), ask(store), ask(store), ask(store));
    assert_eq!(a.len() + b.len() + c.len() + d.len(), TASKS);
    let open = gates(store, &r).await;
    assert_eq!(open.len(), TASKS);
    let asked: std::collections::HashSet<_> = open.iter().map(|g| g.thread_id).collect();
    assert_eq!(asked.len(), TASKS, "one each");
}

async fn run_suite(store: &dyn Store, pool: &Pool) {
    the_fifth_failure_holds_the_task_and_asks_once(store, pool).await;
    an_accepted_task_gets_a_full_set_of_attempts(store, pool).await;
    a_declined_task_stays_off_the_queue(store).await;
    the_last_lapse_is_not_taken_over(store, pool).await;
    a_change_of_state_answers_no_gate(store, pool).await;
    progress_starts_the_count_again(store, pool).await;
    letting_go_for_the_members_own_sake_counts_nothing(store, pool).await;
    a_parked_task_is_not_asked_about(store).await;
    asking_at_once_asks_once(store).await;
}

#[tokio::test]
async fn a_task_that_keeps_failing_waits_for_a_person_on_sqlite() {
    let pool = maidan_search::sqlite_pool_options()
        .connect("sqlite::memory:")
        .await
        .expect("connect");
    sqlx::query("PRAGMA foreign_keys = ON")
        .execute(&pool)
        .await
        .expect("pragma");
    run_sqlite_migrations(&pool).await.expect("migrate");
    let store = SqliteStore::for_tests(pool.clone());
    run_suite(&store, &Pool::Sqlite(pool)).await;
}

#[tokio::test]
async fn a_task_that_keeps_failing_waits_for_a_person_on_postgres() {
    let container = match Postgres::default()
        .with_name("pgvector/pgvector")
        .with_tag("pg17")
        .start()
        .await
    {
        Ok(c) => c,
        Err(err) => {
            maidan_store::test_support::docker::skip_start_failure(err).await;
            return;
        }
    };
    let host = container.get_host().await.expect("host");
    let port = container.get_host_port_ipv4(5432).await.expect("port");
    let pool = PgPoolOptions::new()
        .max_connections(8)
        .acquire_timeout(StdDuration::from_secs(15))
        .connect(&format!(
            "postgres://postgres:postgres@{host}:{port}/postgres"
        ))
        .await
        .expect("connect");
    run_postgres_migrations(&pool).await.expect("migrate");
    let store = PostgresStore::for_tests(pool.clone());
    run_suite(&store, &Pool::Postgres(pool)).await;
}
