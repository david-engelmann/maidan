//! What a claim holder leaves for the next one, on both backends.
//!
//! A lease that lapsed lost everything its worker had not posted, so the next
//! worker began again. A checkpoint is written under the live claim's fence,
//! replaces the one before it and outlives the claim: the next holder reads
//! it, whoever wrote it. A holder whose claim has ended cannot overwrite its
//! successor's, even when the two writes meet, and writing one is the holder's
//! own progress, as posting a message is.

use std::time::Duration as StdDuration;

use chrono::{DateTime, Duration, Utc};
use maidan_store::{prelude::*, run_postgres_migrations, run_sqlite_migrations, StoreError};
use maidan_types::*;
use sqlx::postgres::PgPoolOptions;
use testcontainers::{runners::AsyncRunner, ImageExt};
use testcontainers_modules::postgres::Postgres;

const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";

/// The raw pool, to move time along.
enum Pool {
    Sqlite(sqlx::SqlitePool),
    Postgres(sqlx::PgPool),
}

impl Pool {
    async fn at(&self, sql: &str, at: DateTime<Utc>, thread: ThreadId) {
        let rows = match self {
            Pool::Sqlite(p) => sqlx::query(sql)
                .bind(at.to_rfc3339())
                .bind(thread.0)
                .execute(p)
                .await
                .expect("move time")
                .rows_affected(),
            Pool::Postgres(p) => sqlx::query(sql)
                .bind(at)
                .bind(thread.0)
                .execute(p)
                .await
                .expect("move time")
                .rows_affected(),
        };
        assert_eq!(rows, 1);
    }

    /// Let the lease on `thread` lapse, as time would, with no reaper by.
    async fn lapse(&self, thread: ThreadId) {
        self.at(
            "UPDATE maidan_threads SET assignment_expires_at = $1 WHERE id = $2",
            Utc::now() - Duration::minutes(1),
            thread,
        )
        .await;
    }

    /// Put the holder's acknowledgement `ago` in the past.
    async fn started(&self, thread: ThreadId, ago: Duration) {
        self.at(
            "UPDATE maidan_threads SET work_started_at = $1 WHERE id = $2",
            Utc::now() - ago,
            thread,
        )
        .await;
    }
}

struct Room {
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

fn note(next_step: &str) -> NewClaimCheckpoint {
    NewClaimCheckpoint {
        next_step: Some(next_step.into()),
        ..NewClaimCheckpoint::default()
    }
}

async fn read(store: &dyn Store, thread: ThreadId) -> ClaimCheckpoint {
    store
        .get_claim_checkpoint(thread)
        .await
        .expect("read")
        .expect("a checkpoint")
}

async fn context(store: &dyn Store, thread: ThreadId) -> ThreadContext {
    maidan_store::context_pack::build_thread_context(store, thread, Default::default())
        .await
        .expect("pack")
}

fn assert_lost(refused: Result<ClaimCheckpoint, StoreError>, what: &str) {
    assert!(
        matches!(refused, Err(StoreError::ClaimLost { .. })),
        "{what}: {refused:?}"
    );
}

/// The worker dies part way. The next one, another member, is told where the
/// work stands and that an earlier claim said so, and its own checkpoint then
/// replaces the whole of the first.
async fn a_checkpoint_outlives_the_claim_it_was_written_under(store: &dyn Store, pool: &Pool) {
    let r = room(store, "outlives").await;
    let thread = task(store, &r).await;
    assert_eq!(
        store.get_claim_checkpoint(thread).await.expect("read"),
        None
    );
    let held = next(store, &r, r.a).await.expect("a claims");
    let full = NewClaimCheckpoint {
        done: Some("the lexer".into()),
        remaining: Some("the parser".into()),
        next_step: Some("write parse_expr".into()),
        branch: Some("feat/parser".into()),
        head_sha: Some(HEAD.into()),
    };
    let written = store
        .write_claim_checkpoint(thread, r.a, lease(&held), full)
        .await
        .expect("write");
    assert!(written.current_claim);
    assert_eq!(read(store, thread).await, written, "read as answered");

    pool.lapse(thread).await;
    let taken = next(store, &r, r.b).await.expect("b takes it over");
    let left = read(store, thread).await;
    assert_eq!(
        left,
        ClaimCheckpoint {
            current_claim: false,
            ..written
        },
        "the words are a's, and the claim they came from is over"
    );
    assert_eq!(left.written_by, r.a);
    assert_eq!(left.branch.as_deref(), Some("feat/parser"));
    assert_eq!(left.head_sha.as_deref(), Some(HEAD));
    assert_eq!(left.provenance, CHECKPOINT_PROVENANCE);

    let pack = context(store, thread).await;
    assert_eq!(pack.tail.checkpoint, Some(left), "the pack carries it");

    store
        .write_claim_checkpoint(thread, r.b, lease(&taken), note("run the tests"))
        .await
        .expect("b's own");
    let replaced = read(store, thread).await;
    let again = context(store, thread).await;
    assert_eq!(again.tail.checkpoint.as_ref(), Some(&replaced));
    assert_eq!(
        again.tail.prefix_sha256, pack.tail.prefix_sha256,
        "a checkpoint leaves the part a provider caches as it was"
    );
    assert_eq!(replaced.written_by, r.b);
    assert_eq!(replaced.next_step.as_deref(), Some("run the tests"));
    assert_eq!(
        (replaced.done, replaced.branch, replaced.head_sha),
        (None, None, None),
        "nothing of a's is left under b's name"
    );
}

/// Every way of not holding the live claim is refused, and none of them
/// changes what the holder wrote.
async fn only_the_live_holder_writes_one(store: &dyn Store, pool: &Pool) {
    let r = room(store, "fence").await;
    let thread = task(store, &r).await;
    let first = next(store, &r, r.a).await.expect("a claims");
    let write =
        |member, lease, text| store.write_claim_checkpoint(thread, member, lease, note(text));

    assert_lost(
        write(r.b, lease(&first), "b, with a's token").await,
        "not the holder",
    );
    assert_lost(
        write(r.a, ClaimLeaseId::new(), "guessed").await,
        "a wrong token",
    );
    assert_eq!(
        store.get_claim_checkpoint(thread).await.expect("read"),
        None
    );
    write(r.a, lease(&first), "a's own")
        .await
        .expect("the holder");

    pool.lapse(thread).await;
    assert_lost(
        write(r.a, lease(&first), "late").await,
        "a lapsed lease, before anyone reaps it",
    );
    let second = next(store, &r, r.b).await.expect("b takes it over");
    write(r.b, lease(&second), "b's")
        .await
        .expect("the new holder");
    assert_lost(write(r.a, lease(&first), "back").await, "the old holder");
    assert_eq!(read(store, thread).await.next_step.as_deref(), Some("b's"));

    store
        .release_claim(thread, r.b, lease(&second))
        .await
        .expect("release");
    assert_lost(
        write(r.b, lease(&second), "after").await,
        "after its release",
    );
    assert_eq!(read(store, thread).await.next_step.as_deref(), Some("b's"));

    let missing = store
        .write_claim_checkpoint(ThreadId::new(), r.a, lease(&first), note("nowhere"))
        .await;
    assert!(matches!(missing, Err(StoreError::NotFound)), "{missing:?}");
}

/// A release after a checkpoint has something to show, so the holder is handed
/// the task again and no failed claim is counted. The next hold is judged by
/// itself: the checkpoint it found is not its own.
async fn a_checkpoint_is_the_holds_own_progress(store: &dyn Store, pool: &Pool) {
    let r = room(store, "progress").await;
    let thread = task(store, &r).await;
    let held = next(store, &r, r.a).await.expect("a claims");
    store
        .write_claim_checkpoint(thread, r.a, lease(&held), note("carry on"))
        .await
        .expect("write");
    store
        .release_claim(thread, r.a, lease(&held))
        .await
        .expect("release");
    let again = next(store, &r, r.a).await.expect("not backed off");
    assert_eq!(again.id, thread);

    // The board's progress clock.
    store
        .acknowledge_claim(thread, r.a, lease(&again))
        .await
        .expect("ack");
    pool.started(thread, Duration::hours(2)).await;
    let quiet = store.get_thread(thread).await.expect("thread");
    let since = Utc::now() - quiet.last_progress_at.expect("a clock");
    assert!(
        since > Duration::hours(1),
        "the last hold's checkpoint is not this one's progress: {since}"
    );
    store
        .write_claim_checkpoint(thread, r.a, lease(&again), note("still going"))
        .await
        .expect("write");
    let moving = store.get_thread(thread).await.expect("thread");
    let since = Utc::now() - moving.last_progress_at.expect("a clock");
    assert!(
        since < Duration::minutes(1),
        "a checkpoint moves it: {since}"
    );

    store
        .release_claim(thread, r.a, lease(&again))
        .await
        .expect("release");
    let empty = next(store, &r, r.a).await.expect("not backed off");
    store
        .release_claim(thread, r.a, lease(&empty))
        .await
        .expect("release");
    assert!(
        next(store, &r, r.a).await.is_none(),
        "a hold that left nothing is still an empty one"
    );
}

/// A holder writing while its claim is being taken over waits for the
/// takeover, and is then refused.
async fn a_write_that_meets_a_takeover_is_refused(store: &PostgresStore, pool: &sqlx::PgPool) {
    let r = room(store, "race").await;
    let thread = task(store, &r).await;
    let held = next(store, &r, r.a).await.expect("a claims");
    let mut takeover = pool.begin().await.expect("begin");
    sqlx::query("UPDATE maidan_threads SET assignee_id = $1, claim_lease_id = $2 WHERE id = $3")
        .bind(r.b.0)
        .bind(ClaimLeaseId::new().0)
        .bind(thread.0)
        .execute(&mut *takeover)
        .await
        .expect("take over");
    let write = store.write_claim_checkpoint(thread, r.a, lease(&held), note("stale"));
    let finish = async {
        for tries in 0.. {
            let waiting: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM pg_stat_activity
                 WHERE wait_event_type = 'Lock' AND query LIKE 'UPDATE maidan_threads%'",
            )
            .fetch_one(pool)
            .await
            .expect("activity");
            if waiting > 0 {
                break;
            }
            assert!(tries < 200, "the write never waited for the takeover");
            tokio::time::sleep(StdDuration::from_millis(25)).await;
        }
        takeover.commit().await.expect("commit");
    };
    let (refused, ()) = tokio::join!(write, finish);
    assert_lost(refused, "a write behind a takeover");
    assert_eq!(
        store.get_claim_checkpoint(thread).await.expect("read"),
        None
    );
}

async fn run_suite(store: &dyn Store, pool: &Pool) {
    a_checkpoint_outlives_the_claim_it_was_written_under(store, pool).await;
    only_the_live_holder_writes_one(store, pool).await;
    a_checkpoint_is_the_holds_own_progress(store, pool).await;
}

#[tokio::test]
async fn a_checkpoint_reaches_the_next_holder_on_sqlite() {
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
async fn a_checkpoint_reaches_the_next_holder_on_postgres() {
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
    a_write_that_meets_a_takeover_is_refused(&store, &pool).await;
    run_suite(&store, &Pool::Postgres(pool)).await;
}
