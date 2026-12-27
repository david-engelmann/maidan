//! One record for each claim that ends, on both backends (Next 64).
//!
//! The thread row knows only the claim it has now, so nothing could say how
//! long an earlier one lasted. The database records a claim as it is cleared or
//! replaced, whatever did it, and each record is handed to the trace exporter
//! once.

use std::time::Duration as StdDuration;

use chrono::{DateTime, Duration, Utc};
use maidan_store::{prelude::*, run_postgres_migrations, run_sqlite_migrations};
use maidan_types::*;
use sqlx::postgres::PgPoolOptions;
use testcontainers::{runners::AsyncRunner, ImageExt};
use testcontainers_modules::postgres::Postgres;

/// The raw pool, to move time along.
enum Pool {
    Sqlite(sqlx::SqlitePool),
    Postgres(sqlx::PgPool),
}

impl Pool {
    /// Make `thread`'s claim one that was taken at `from`, with a lease to
    /// `until`.
    async fn held(&self, thread: ThreadId, from: DateTime<Utc>, until: DateTime<Utc>) {
        let sql =
            "UPDATE maidan_threads SET claimed_at = $1, assignment_expires_at = $2 WHERE id = $3";
        let rows = match self {
            Pool::Sqlite(p) => sqlx::query(sql)
                .bind(from.to_rfc3339())
                .bind(until.to_rfc3339())
                .bind(thread.0)
                .execute(p)
                .await
                .expect("move time")
                .rows_affected(),
            Pool::Postgres(p) => sqlx::query(sql)
                .bind(from)
                .bind(until)
                .bind(thread.0)
                .execute(p)
                .await
                .expect("move time")
                .rows_affected(),
        };
        assert_eq!(rows, 1);
    }
}

struct Room {
    workspace: WorkspaceId,
    channel: ChannelId,
    a: MemberId,
    b: MemberId,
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
    let mut seats = Vec::new();
    for handle in ["a", "b"] {
        seats.push(
            store
                .create_member(NewMember {
                    workspace_id: ws,
                    handle: handle.into(),
                    display_name: None,
                    kind: MemberKind::Agent,
                })
                .await
                .expect("member")
                .id,
        );
    }
    Room {
        workspace: ws,
        channel,
        a: seats[0],
        b: seats[1],
    }
}

async fn task(store: &dyn Store, r: &Room) -> ThreadId {
    store
        .create_thread(NewThread {
            channel_id: r.channel,
            parent_thread_id: None,
            title: Some("write the parser".into()),
            description: None,
            created_by: None,
        })
        .await
        .expect("thread")
        .id
}

async fn next(store: &dyn Store, r: &Room, member: MemberId) -> Option<Thread> {
    store
        .claim_next_thread(r.channel, member, Some(600), None)
        .await
        .expect("claim next")
}

fn lease(thread: &Thread) -> ClaimLeaseId {
    thread.claim_lease_id.expect("a leased claim")
}

/// A time both backends keep whole.
fn ago(minutes: i64) -> DateTime<Utc> {
    let now = Utc::now() - Duration::minutes(minutes);
    DateTime::from_timestamp(now.timestamp(), 0).expect("in range")
}

async fn taken(store: &dyn Store, limit: i64) -> Vec<EndedClaim> {
    store
        .take_untraced_claims(ago(24 * 60), limit)
        .await
        .expect("take")
}

/// The one claim that ended since the last look.
async fn ended(store: &dyn Store) -> EndedClaim {
    let mut claims = taken(store, 10).await;
    assert_eq!(claims.len(), 1, "{claims:?}");
    claims.remove(0)
}

async fn a_release_ends_a_claim_and_a_renewal_does_not(store: &dyn Store, pool: &Pool) {
    let r = room(store, "release").await;
    let thread = task(store, &r).await;
    let held = next(store, &r, r.a).await.expect("a claim");
    let from = ago(30);
    pool.held(thread, from, Utc::now() + Duration::minutes(5))
        .await;
    let acknowledged = store
        .acknowledge_claim(thread, r.a, lease(&held))
        .await
        .expect("acknowledge")
        .work_started_at;
    store
        .renew_claim(thread, r.a, lease(&held), 600)
        .await
        .expect("renew");
    assert_eq!(taken(store, 10).await, [], "the claim is still held");

    let before = Utc::now();
    store
        .release_claim(thread, r.a, lease(&held))
        .await
        .expect("release");
    let claim = ended(store).await;
    assert_eq!(claim.lease_id, lease(&held));
    assert_eq!((claim.thread_id, claim.member_id), (thread, r.a));
    assert_eq!(claim.workspace_id, r.workspace);
    assert_eq!(claim.claimed_at, from);
    assert_eq!(claim.acknowledged_at, acknowledged);
    assert_eq!(claim.ended_as, ClaimEnd::Released);
    assert!(
        claim.ended_at >= before - Duration::seconds(1) && claim.ended_at <= Utc::now(),
        "{claim:?}"
    );
    assert_eq!(taken(store, 10).await, [], "each claim is handed out once");
}

async fn close(store: &dyn Store, thread: ThreadId, by: MemberId) {
    for action in [
        maidan_fsm::ThreadAction::StartReview,
        maidan_fsm::ThreadAction::Close,
    ] {
        store
            .transition_thread(thread, by, action)
            .await
            .expect("transition");
    }
}

/// Whoever notices, the claim ended when its lease ran out.
async fn a_lapsed_claim_ended_when_its_lease_did(store: &dyn Store, pool: &Pool) {
    let r = room(store, "lapse").await;
    let thread = task(store, &r).await;
    let (from, until) = (ago(30), ago(10));

    let first = next(store, &r, r.a).await.expect("a claim");
    pool.held(thread, from, until).await;
    let reaped = store
        .reap_expired_claims(Utc::now(), 10)
        .await
        .expect("reap");
    assert_eq!(reaped.len(), 1);
    let claim = ended(store).await;
    assert_eq!(claim.lease_id, lease(&first));
    assert_eq!((claim.claimed_at, claim.ended_at), (from, until));
    assert_eq!(claim.ended_as, ClaimEnd::Lapsed);
    assert_eq!(claim.acknowledged_at, None, "it never said it had started");

    let second = next(store, &r, r.a).await.expect("a claim");
    pool.held(thread, from, until).await;
    next(store, &r, r.b)
        .await
        .expect("the lapsed claim is taken over");
    let claim = ended(store).await;
    assert_eq!(claim.lease_id, lease(&second));
    assert_eq!((claim.member_id, claim.ended_at), (r.a, until));
    assert_eq!(claim.ended_as, ClaimEnd::Lapsed);
}

async fn a_hand_off_a_close_and_a_cancel_each_end_one(store: &dyn Store, _pool: &Pool) {
    let r = room(store, "other ends").await;
    let thread = task(store, &r).await;
    let first = next(store, &r, r.a).await.expect("a claim");
    let handed = store.assign_thread(thread, r.b).await.expect("hand off");
    assert_eq!(handed.assignee_id, Some(r.b));
    let claim = ended(store).await;
    assert_eq!((claim.lease_id, claim.member_id), (lease(&first), r.a));
    assert_eq!(claim.ended_as, ClaimEnd::Taken);

    close(store, thread, r.b).await;
    let claim = ended(store).await;
    assert_eq!((claim.lease_id, claim.member_id), (lease(&handed), r.b));
    assert_eq!(claim.ended_as, ClaimEnd::Closed);

    let thread = task(store, &r).await;
    let held = next(store, &r, r.a).await.expect("a claim");
    store
        .cancel_thread(thread, r.b, "not needed", CancelAuthority::Transition)
        .await
        .expect("cancel");
    let claim = ended(store).await;
    assert_eq!(claim.lease_id, lease(&held));
    assert_eq!(claim.ended_as, ClaimEnd::Closed);
}

async fn old_claims_and_more_than_were_asked_for_stay(store: &dyn Store, pool: &Pool) {
    let r = room(store, "bounds").await;
    let mut leases = Vec::new();
    // Ended 50, 40 and 30 minutes ago, and one two days ago.
    for minutes in [50, 40, 30, 2 * 24 * 60] {
        let thread = task(store, &r).await;
        let held = next(store, &r, r.a).await.expect("a claim");
        assert_eq!(held.id, thread);
        pool.held(thread, ago(minutes + 5), ago(minutes)).await;
        store
            .reap_expired_claims(Utc::now(), 10)
            .await
            .expect("reap");
        // Close it, so the next claim is the next task.
        close(store, thread, r.b).await;
        leases.push(lease(&held));
    }
    let got = |claims: Vec<EndedClaim>| claims.iter().map(|c| c.lease_id).collect::<Vec<_>>();
    assert_eq!(got(taken(store, 2).await), leases[..2]);
    assert_eq!(got(taken(store, 2).await), leases[2..3]);
    assert_eq!(got(taken(store, 2).await), [], "two days ago is history");
}

async fn two_replicas_split_the_claims(store: &dyn Store) {
    let r = room(store, "replicas").await;
    let mut leases = Vec::new();
    for _ in 0..12 {
        let thread = task(store, &r).await;
        let held = next(store, &r, r.a).await.expect("a claim");
        close(store, thread, r.b).await;
        leases.push(lease(&held));
    }
    let (one, two) = tokio::join!(taken(store, 20), taken(store, 20));
    let mut got: Vec<_> = one.iter().chain(&two).map(|c| c.lease_id).collect();
    got.sort_by_key(|lease| lease.0);
    leases.sort_by_key(|lease| lease.0);
    assert_eq!(got, leases);
}

async fn run_suite(store: &dyn Store, pool: &Pool) {
    a_release_ends_a_claim_and_a_renewal_does_not(store, pool).await;
    a_lapsed_claim_ended_when_its_lease_did(store, pool).await;
    a_hand_off_a_close_and_a_cancel_each_end_one(store, pool).await;
    old_claims_and_more_than_were_asked_for_stay(store, pool).await;
}

#[tokio::test]
async fn every_claim_that_ends_is_recorded_once_on_sqlite() {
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
async fn every_claim_that_ends_is_recorded_once_on_postgres() {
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
        .max_connections(4)
        .acquire_timeout(StdDuration::from_secs(15))
        .connect(&format!(
            "postgres://postgres:postgres@{host}:{port}/postgres"
        ))
        .await
        .expect("connect");
    run_postgres_migrations(&pool).await.expect("migrate");
    let store = PostgresStore::for_tests(pool.clone());
    run_suite(&store, &Pool::Postgres(pool)).await;
    two_replicas_split_the_claims(&store).await;
}
