//! A release that says "no capacity until T", on both backends.
//!
//! A claimant whose provider ran out of quota let go of its task the same way
//! as one that gave up: the task was held back from it, and it was offered the
//! next one, which it could not run either. Now the release says the member is
//! out, and until when: `claim_next` offers it nothing in the workspace until
//! then, everyone else is handed the task at once, and nothing about the
//! thread is held against the member. The claimer's queue count agrees with
//! `claim_next` throughout, and no other member or workspace feels it.

use std::time::Duration as StdDuration;

use chrono::{DateTime, Duration, Utc};
use maidan_store::{prelude::*, run_postgres_migrations, run_sqlite_migrations, StoreError};
use maidan_types::*;
use sqlx::postgres::PgPoolOptions;
use sqlx::Row;
use testcontainers::{runners::AsyncRunner, ImageExt};
use testcontainers_modules::postgres::Postgres;

/// The raw pool, to read what a release left and to move time along.
enum Pool {
    Sqlite(sqlx::SqlitePool),
    Postgres(sqlx::PgPool),
}

impl Pool {
    async fn out_until(&self, member: MemberId) -> Option<DateTime<Utc>> {
        const SQL: &str = "SELECT no_capacity_until FROM maidan_members WHERE id = $1";
        match self {
            Pool::Sqlite(p) => sqlx::query(SQL)
                .bind(member.0)
                .fetch_one(p)
                .await
                .expect("read hold")
                .get(0),
            Pool::Postgres(p) => sqlx::query(SQL)
                .bind(member.0)
                .fetch_one(p)
                .await
                .expect("read hold")
                .get(0),
        }
    }

    /// Move `member`'s hold into the past, as time would.
    async fn run_out(&self, member: MemberId) {
        const SQL: &str = "UPDATE maidan_members SET no_capacity_until = $1 WHERE id = $2";
        let past = Utc::now() - Duration::seconds(1);
        match self {
            Pool::Sqlite(p) => {
                sqlx::query(SQL)
                    .bind(past.to_rfc3339())
                    .bind(member.0)
                    .execute(p)
                    .await
                    .expect("run out");
            }
            Pool::Postgres(p) => {
                sqlx::query(SQL)
                    .bind(past)
                    .bind(member.0)
                    .execute(p)
                    .await
                    .expect("run out");
            }
        }
    }

    /// The rows a thread keeps against `member`: a decline of it, or an empty
    /// release's backoff.
    async fn held_against(&self, thread: ThreadId, member: MemberId) -> i64 {
        const SQL: &str = "SELECT
            (SELECT COUNT(*) FROM maidan_claim_declines
             WHERE thread_id = $1 AND member_id = $2)
          + (SELECT COUNT(*) FROM maidan_thread_workers
             WHERE thread_id = $1 AND member_id = $2
               AND (empty_releases > 0 OR reclaim_after IS NOT NULL))";
        match self {
            Pool::Sqlite(p) => sqlx::query(SQL)
                .bind(thread.0)
                .bind(member.0)
                .fetch_one(p)
                .await
                .expect("held against")
                .get(0),
            Pool::Postgres(p) => sqlx::query(SQL)
                .bind(thread.0)
                .bind(member.0)
                .fetch_one(p)
                .await
                .expect("held against")
                .get(0),
        }
    }
}

struct Room {
    ws: WorkspaceId,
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
        ws,
        channel,
        a: seats[0],
        b: seats[1],
    }
}

/// Titles differ, or the fingerprint withholds the later one as a duplicate.
async fn task(store: &dyn Store, channel: ChannelId, title: &str) -> ThreadId {
    store
        .create_thread(NewThread {
            channel_id: channel,
            parent_thread_id: None,
            title: Some(title.into()),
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

async fn ready(store: &dyn Store, r: &Room, member: MemberId) -> i64 {
    store
        .workspace_queue_depth(r.ws, member, None, None, None, true)
        .await
        .expect("depth")
        .ready
}

fn lease(thread: &Thread) -> ClaimLeaseId {
    thread.claim_lease_id.expect("a leased claim")
}

/// `member` lets go of `held`, out of capacity until `until`. Returns the note
/// its assignment event carries.
async fn out(
    store: &dyn Store,
    held: &Thread,
    member: MemberId,
    until: Option<DateTime<Utc>>,
) -> String {
    let (_, stored) = store
        .release_claim_with_event(
            held.id,
            member,
            lease(held),
            Some(ClaimDecline::NoCapacity { until }),
        )
        .await
        .expect("release");
    stored.payload["note"].as_str().expect("a note").to_owned()
}

fn near(at: Option<DateTime<Utc>>, want: DateTime<Utc>, what: &str) {
    let at = at.unwrap_or_else(|| panic!("{what}: no hold"));
    assert!(
        (at - want).num_seconds().abs() <= 5,
        "{what}: held until {at}, wanted {want}"
    );
}

/// The member is offered nothing in the workspace, not only not that thread;
/// the thread goes to someone else at once; and it holds nothing against the
/// member, who is handed it again once the time has passed.
async fn a_member_out_of_capacity_is_offered_nothing_until_then(store: &dyn Store, pool: &Pool) {
    let r = room(store, "out").await;
    let first = task(store, r.channel, "first").await;
    let second = task(store, r.channel, "second").await;
    let held = next(store, &r, r.a).await.expect("first");
    assert_eq!(held.id, first);

    let until = Utc::now() + Duration::hours(5);
    let note = out(store, &held, r.a, Some(until)).await;
    assert!(
        note.contains("no capacity until") && note.contains(&until.format("%H:%M:%S").to_string()),
        "the event says until when: {note}"
    );
    near(pool.out_until(r.a).await, until, "the time it named");
    assert_eq!(pool.held_against(first, r.a).await, 0);

    assert!(
        next(store, &r, r.a).await.is_none(),
        "second is not offered"
    );
    assert_eq!(ready(store, &r, r.a).await, 0, "its count agrees");
    assert_eq!(ready(store, &r, r.b).await, 2, "nobody else feels it");
    let taken = next(store, &r, r.b).await.expect("handed over at once");
    assert_eq!(taken.id, first);
    store
        .release_claim_with_event(first, r.b, lease(&taken), Some(ClaimDecline::Unworkable))
        .await
        .expect("b lets go");

    pool.run_out(r.a).await;
    assert_eq!(ready(store, &r, r.a).await, 2);
    let back = next(store, &r, r.a).await.expect("offered work again");
    assert_eq!(back.id, first, "the same thread, with nothing against it");
    let _ = second;
}

/// A release that names no time holds the default, and never cuts short a
/// longer hold another run of the member already named. A time that is named
/// replaces the one before it, sooner or later.
async fn the_default_never_shortens_a_named_time(store: &dyn Store, pool: &Pool) {
    let r = room(store, "default").await;
    let mut held = Vec::new();
    for title in ["one", "two", "three", "four"] {
        task(store, r.channel, title).await;
        held.push(next(store, &r, r.a).await.expect("a task"));
    }
    let default = Duration::seconds(NO_CAPACITY_DEFAULT_SECS);

    let note = out(store, &held[0], r.a, None).await;
    assert!(!note.contains("until"), "no time was named: {note}");
    near(pool.out_until(r.a).await, Utc::now() + default, "default");

    let far = Utc::now() + Duration::days(6);
    out(store, &held[1], r.a, Some(far)).await;
    near(pool.out_until(r.a).await, far, "a named time replaces");
    out(store, &held[2], r.a, None).await;
    near(pool.out_until(r.a).await, far, "the default does not");
    let past = Utc::now() - Duration::minutes(1);
    out(store, &held[3], r.a, Some(past)).await;
    assert!(
        next(store, &r, r.a).await.is_some(),
        "a limit that has already reset holds nothing"
    );
}

/// The member's own direct claim ends the hold; an assignment someone else
/// makes, and another member's claim, do not.
async fn only_the_members_own_direct_claim_ends_it(store: &dyn Store, pool: &Pool) {
    let r = room(store, "direct").await;
    let first = task(store, r.channel, "first").await;
    let second = task(store, r.channel, "second").await;
    let third = task(store, r.channel, "third").await;
    let held = next(store, &r, r.a).await.expect("first");
    let until = Utc::now() + Duration::hours(5);
    out(store, &held, r.a, Some(until)).await;

    let (claim, _) = store
        .claim_thread_with_event(first, r.b)
        .await
        .expect("b claims");
    assert!(claim.claimed);
    store
        .assign_thread_with_event(second, r.a, r.b, None)
        .await
        .expect("b assigns to a");
    near(pool.out_until(r.a).await, until, "still out");
    let (lost, _) = store
        .claim_thread_with_event(first, r.a)
        .await
        .expect("a claim that loses");
    assert!(!lost.claimed);
    near(
        pool.out_until(r.a).await,
        until,
        "a lost claim says nothing",
    );

    let (won, _) = store
        .claim_thread_with_event(third, r.a)
        .await
        .expect("a claims by name");
    assert!(won.claimed);
    assert_eq!(pool.out_until(r.a).await, None);
    let fourth = task(store, r.channel, "fourth").await;
    assert_eq!(next(store, &r, r.a).await.map(|t| t.id), Some(fourth));
}

/// A thread kept for a member that is out goes to someone else.
async fn a_preferred_member_that_is_out_keeps_no_turn(store: &dyn Store) {
    let r = room(store, "preferred").await;
    let first = task(store, r.channel, "first").await;
    let held = next(store, &r, r.a).await.expect("first");
    out(store, &held, r.a, Some(Utc::now() + Duration::hours(5))).await;
    store
        .set_thread_attributes(
            first,
            TaskAttributes {
                preferred_claimant: Some(r.a),
                prefer_until: Some(Utc::now() + Duration::minutes(30)),
                ..TaskAttributes::default()
            },
        )
        .await
        .expect("prefer a");
    assert_eq!(next(store, &r, r.b).await.map(|t| t.id), Some(first));
}

/// Only the holder of the live lease says it is out, and only for itself: a
/// member of another workspace, a stale token and a released claim change
/// nothing, in either workspace.
async fn only_the_holder_can_say_so(store: &dyn Store, pool: &Pool) {
    let mine = room(store, "mine").await;
    let theirs = room(store, "theirs").await;
    let here = task(store, mine.channel, "here").await;
    let there = task(store, theirs.channel, "there").await;
    let held = next(store, &mine, mine.a).await.expect("here");
    let until = Some(Utc::now() + Duration::hours(1));
    for (who, token) in [
        (theirs.a, lease(&held)),
        (mine.b, lease(&held)),
        (mine.a, ClaimLeaseId::new()),
    ] {
        let refused = store
            .release_claim_with_event(here, who, token, Some(ClaimDecline::NoCapacity { until }))
            .await;
        assert!(
            matches!(refused, Err(StoreError::ClaimLost(_))),
            "got {refused:?}"
        );
        assert_eq!(pool.out_until(who).await, None);
    }
    out(store, &held, mine.a, until).await;
    assert_eq!(
        next(store, &theirs, theirs.a).await.map(|t| t.id),
        Some(there)
    );
}

/// Runs `change` while another transaction holds `member`'s row, as a SCIM
/// deactivation does before it releases the member's threads, and checks that
/// `change` waits for the member without having locked `thread`: the other
/// order is a deadlock.
async fn waits_for_the_member_first<T>(
    pool: &sqlx::PgPool,
    member: MemberId,
    thread: ThreadId,
    change: impl std::future::Future<Output = T>,
) -> T {
    let mut scim = pool.begin().await.expect("begin");
    sqlx::query("SELECT 1 FROM maidan_members WHERE id = $1 FOR NO KEY UPDATE")
        .bind(member.0)
        .execute(&mut *scim)
        .await
        .expect("lock the member");
    let deactivate = async {
        let waiting = "SELECT COUNT(*) FROM pg_stat_activity
                       WHERE datname = current_database() AND wait_event_type = 'Lock'";
        for tries in 0.. {
            let blocked: i64 = sqlx::query_scalar(waiting)
                .fetch_one(pool)
                .await
                .expect("activity");
            if blocked > 0 {
                break;
            }
            assert!(tries < 200, "the change never waited for the member");
            tokio::time::sleep(StdDuration::from_millis(25)).await;
        }
        sqlx::query("SELECT 1 FROM maidan_threads WHERE id = $1 FOR UPDATE NOWAIT")
            .bind(thread.0)
            .execute(&mut *scim)
            .await
            .expect("the waiting change holds no thread lock");
        scim.commit().await.expect("commit");
    };
    let (changed, ()) = tokio::join!(change, deactivate);
    changed
}

async fn the_member_is_locked_before_the_thread(store: &dyn Store, pool: &sqlx::PgPool) {
    let r = room(store, "lock order").await;
    let first = task(store, r.channel, "first").await;
    let second = task(store, r.channel, "second").await;
    let held = next(store, &r, r.a).await.expect("first");
    let until = Some(Utc::now() + Duration::hours(1));
    waits_for_the_member_first(pool, r.a, first, out(store, &held, r.a, until)).await;
    let claim = store.claim_thread_with_event(second, r.a);
    let (claim, _) = waits_for_the_member_first(pool, r.a, second, claim)
        .await
        .expect("claim by name");
    assert!(claim.claimed);
}

async fn run_suite(store: &dyn Store, pool: &Pool) {
    a_member_out_of_capacity_is_offered_nothing_until_then(store, pool).await;
    the_default_never_shortens_a_named_time(store, pool).await;
    only_the_members_own_direct_claim_ends_it(store, pool).await;
    a_preferred_member_that_is_out_keeps_no_turn(store).await;
    only_the_holder_can_say_so(store, pool).await;
}

#[tokio::test]
async fn a_release_can_say_no_capacity_until_a_time_on_sqlite() {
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
async fn a_release_can_say_no_capacity_until_a_time_on_postgres() {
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
    the_member_is_locked_before_the_thread(&store, &pool).await;
    run_suite(&store, &Pool::Postgres(pool)).await;
}
