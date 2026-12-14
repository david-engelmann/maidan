//! A preferred claimant, on both backends.
//!
//! A re-review that answers a reviewer's findings is best done by that
//! reviewer, whose context still holds them, but `claim_next` handed it to
//! whichever seat asked first. A thread's attributes may now name a
//! `preferred_claimant` and the end of its turn, `prefer_until`, at most an
//! hour ahead. Until then `claim_next` hands the thread to no other member
//! while the preferred one may take it, the preferred one is handed it ahead
//! of older work, and every member's queue count agrees. A preferred member
//! that could not be handed the thread (backed off from it, frozen, of the
//! family that wrote the change a review reviews, outside the private
//! channel it is in, or erased) holds nothing back. A member of another
//! workspace or of none, a preference without its end and a turn longer than
//! an hour are refused when set, and attributes set without the preference
//! clear it.

use std::time::Duration as StdDuration;

use chrono::{Duration, Utc};
use maidan_store::{prelude::*, run_postgres_migrations, run_sqlite_migrations, StoreError};
use maidan_types::*;
use sqlx::postgres::PgPoolOptions;
use testcontainers::{runners::AsyncRunner, ImageExt};
use testcontainers_modules::postgres::Postgres;

const LEASE_SECS: i64 = 600;

/// The raw pool, for the writes the store has no call for: a usage record
/// outside a claim, and a turn ending as time would end it.
enum Pool {
    Sqlite(sqlx::SqlitePool),
    Postgres(sqlx::PgPool),
}

impl Pool {
    /// `reporter` used `model` on `thread` in `ws`.
    async fn usage(&self, ws: WorkspaceId, thread: ThreadId, reporter: MemberId, model: &str) {
        let columns = "(usage_report_id, workspace_id, thread_id, reporter_id, claim_lease_id,
             model, input_tokens, output_tokens, cache_read_tokens, cache_write_5m_tokens,
             input_price, output_price, cache_read_price, cache_write_5m_price, usd_micros, turns)";
        match self {
            Pool::Sqlite(p) => {
                sqlx::query(&format!(
                    "INSERT INTO maidan_usage_ledger {columns}
                     VALUES (?, ?, ?, ?, ?, ?, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0)"
                ))
                .bind(uuid::Uuid::now_v7())
                .bind(ws.0)
                .bind(thread.0)
                .bind(reporter.0)
                .bind(uuid::Uuid::now_v7())
                .bind(model)
                .execute(p)
                .await
                .expect("usage");
            }
            Pool::Postgres(p) => {
                sqlx::query(&format!(
                    "INSERT INTO maidan_usage_ledger {columns}
                     VALUES ($1, $2, $3, $4, $5, $6, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0)"
                ))
                .bind(uuid::Uuid::now_v7())
                .bind(ws.0)
                .bind(thread.0)
                .bind(reporter.0)
                .bind(uuid::Uuid::now_v7())
                .bind(model)
                .execute(p)
                .await
                .expect("usage");
            }
        }
    }

    /// Erase `member`, as a SCIM delete does: its row stays, tombstoned.
    async fn tombstone(&self, member: MemberId) {
        let now = Utc::now();
        match self {
            Pool::Sqlite(p) => {
                sqlx::query("UPDATE maidan_members SET tombstoned_at = ? WHERE id = ?")
                    .bind(now.to_rfc3339())
                    .bind(member.0)
                    .execute(p)
                    .await
                    .expect("tombstone");
            }
            Pool::Postgres(p) => {
                sqlx::query("UPDATE maidan_members SET tombstoned_at = $1 WHERE id = $2")
                    .bind(now)
                    .bind(member.0)
                    .execute(p)
                    .await
                    .expect("tombstone");
            }
        }
    }

    /// End the preferred claimant's turn on `thread`, as time would.
    async fn end_turn(&self, thread: ThreadId) {
        let past = Utc::now() - Duration::minutes(1);
        match self {
            Pool::Sqlite(p) => {
                sqlx::query(
                    "UPDATE maidan_thread_attributes SET prefer_until = ? WHERE thread_id = ?",
                )
                .bind(past.to_rfc3339())
                .bind(thread.0)
                .execute(p)
                .await
                .expect("end turn");
            }
            Pool::Postgres(p) => {
                sqlx::query(
                    "UPDATE maidan_thread_attributes SET prefer_until = $1 WHERE thread_id = $2",
                )
                .bind(past)
                .bind(thread.0)
                .execute(p)
                .await
                .expect("end turn");
            }
        }
    }
}

/// A workspace with one channel and two seats: `a`, whom threads are kept
/// for, and `b`, who asks for work beside it.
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

/// Attributes that keep a thread for `member` until `secs` from now.
fn kept_for(member: MemberId, secs: i64) -> TaskAttributes {
    TaskAttributes {
        preferred_claimant: Some(member),
        prefer_until: Some(Utc::now() + Duration::seconds(secs)),
        ..TaskAttributes::default()
    }
}

fn new_thread(r: &Room, title: &str) -> NewThread {
    NewThread {
        channel_id: r.channel,
        parent_thread_id: None,
        title: Some(title.into()),
        description: None,
        created_by: None,
    }
}

/// A thread titled `title` with `attributes`; titles differ, or the
/// fingerprint withholds the later one as a duplicate.
async fn task(
    store: &dyn Store,
    r: &Room,
    title: &str,
    attributes: TaskAttributes,
) -> Result<ThreadId, StoreError> {
    store
        .create_thread_with_footprint(new_thread(r, title), None, Some(attributes), None)
        .await
        .map(|(thread, _)| thread.id)
}

async fn next(store: &dyn Store, r: &Room, member: MemberId) -> Option<ThreadId> {
    store
        .claim_next_thread(r.channel, member, Some(LEASE_SECS), None)
        .await
        .expect("claim next")
        .map(|thread| thread.id)
}

async fn ready(store: &dyn Store, r: &Room, member: MemberId) -> i64 {
    store
        .workspace_queue_depth(r.ws, member, None, None, None, true)
        .await
        .expect("depth")
        .ready
}

fn assert_invalid(result: Result<impl std::fmt::Debug, StoreError>, what: &str) {
    match result {
        Err(StoreError::InvalidInput(message)) => {
            assert!(
                message.contains("prefer"),
                "{what}: the refusal names the preference: {message}"
            );
        }
        other => panic!("{what}: expected an invalid-input refusal, got {other:?}"),
    }
}

/// Until its turn ends, a kept thread goes to no one else, the counts agree,
/// and the attributes read back as they were set.
async fn a_kept_thread_waits_for_its_member(store: &dyn Store, pool: &Pool) {
    let r = room(store, "kept").await;
    let open = task(store, &r, "open", TaskAttributes::default())
        .await
        .expect("open thread");
    let attributes = kept_for(r.a, 1800);
    let kept = task(store, &r, "kept", attributes.clone())
        .await
        .expect("kept thread");

    let read = store.get_thread_attributes(kept).await.expect("attributes");
    assert_eq!(read.preferred_claimant, Some(r.a));
    let (set, stored) = (
        attributes.prefer_until.expect("set"),
        read.prefer_until.expect("stored"),
    );
    assert!(
        (stored - set).num_milliseconds().abs() < 1,
        "prefer_until reads back as set: {stored} vs {set}"
    );

    assert_eq!(ready(store, &r, r.a).await, 2, "a may take both");
    assert_eq!(
        ready(store, &r, r.b).await,
        1,
        "b may take only the open one"
    );
    assert_eq!(next(store, &r, r.b).await, Some(open));
    assert_eq!(
        next(store, &r, r.b).await,
        None,
        "the kept thread waits for a"
    );
    assert_eq!(ready(store, &r, r.b).await, 0);
    assert_eq!(next(store, &r, r.a).await, Some(kept));

    // Once the turn ends, anyone may be handed the thread.
    let later = task(store, &r, "later", kept_for(r.a, 1800))
        .await
        .expect("later thread");
    assert_eq!(next(store, &r, r.b).await, None, "kept for a");
    pool.end_turn(later).await;
    assert_eq!(ready(store, &r, r.b).await, 1, "the turn is over");
    assert_eq!(next(store, &r, r.b).await, Some(later));

    // A turn already over when it is set holds nothing back: a client that
    // restates the attributes it read is not refused for it.
    let past = task(store, &r, "past", kept_for(r.a, -60))
        .await
        .expect("a past turn is accepted");
    assert_eq!(next(store, &r, r.b).await, Some(past));
}

/// Among work of the same aged priority, the member a thread is kept for is
/// handed it ahead of older work.
async fn the_kept_thread_comes_first_for_its_member(store: &dyn Store) {
    let r = room(store, "first").await;
    let older = task(store, &r, "older", TaskAttributes::default())
        .await
        .expect("older thread");
    let kept = task(store, &r, "kept", kept_for(r.a, 1800))
        .await
        .expect("kept thread");
    assert_eq!(next(store, &r, r.a).await, Some(kept), "kept work first");
    assert_eq!(next(store, &r, r.a).await, Some(older));
}

/// A preferred member who may not take the thread holds nothing back.
async fn a_member_who_may_not_take_it_holds_nothing(store: &dyn Store, pool: &Pool) {
    // Backed off: a took the thread and let go with nothing to show.
    let r = room(store, "backed-off").await;
    let kept = task(store, &r, "kept", kept_for(r.a, 1800))
        .await
        .expect("kept thread");
    let held = store
        .claim_next_thread(r.channel, r.a, Some(LEASE_SECS), None)
        .await
        .expect("claim next")
        .expect("a is handed its thread");
    assert_eq!(held.id, kept);
    let lease = held.claim_lease_id.expect("a leased claim");
    store
        .acknowledge_claim(kept, r.a, lease)
        .await
        .expect("acknowledge");
    store
        .release_claim_with_event(kept, r.a, lease, None)
        .await
        .expect("plain release");
    assert_eq!(ready(store, &r, r.a).await, 0, "a is backed off");
    assert_eq!(ready(store, &r, r.b).await, 1, "so b may take it");
    assert_eq!(next(store, &r, r.b).await, Some(kept));

    // Frozen.
    let r = room(store, "frozen").await;
    let kept = task(store, &r, "kept", kept_for(r.a, 1800))
        .await
        .expect("kept thread");
    assert_eq!(ready(store, &r, r.b).await, 0);
    store
        .freeze_member(r.a, r.b, Some("stop"))
        .await
        .expect("freeze");
    assert_eq!(
        ready(store, &r, r.b).await,
        1,
        "a frozen member keeps nothing"
    );
    assert_eq!(next(store, &r, r.b).await, Some(kept));

    // Unable to read it: a private channel `a` is not in, though `b` is.
    let r = room(store, "private").await;
    let private = store
        .create_channel(NewChannel {
            workspace_id: r.ws,
            name: "private".into(),
            topic: None,
            private: true,
        })
        .await
        .expect("private channel")
        .id;
    store
        .add_channel_member(private, r.b, ChannelMemberRole::Member)
        .await
        .expect("b joins");
    let (hidden, _) = store
        .create_thread_with_footprint(
            NewThread {
                channel_id: private,
                ..new_thread(&r, "hidden")
            },
            None,
            Some(kept_for(r.a, 1800)),
            None,
        )
        .await
        .expect("kept thread in the private channel");
    assert_eq!(
        ready(store, &r, r.b).await,
        1,
        "a cannot read it, so b may take it"
    );
    let handed = store
        .claim_next_thread(private, r.b, Some(LEASE_SECS), None)
        .await
        .expect("claim next")
        .map(|thread| thread.id);
    assert_eq!(handed, Some(hidden.id));

    // Erased.
    let r = room(store, "erased").await;
    let kept = task(store, &r, "kept", kept_for(r.a, 1800))
        .await
        .expect("kept thread");
    assert_eq!(ready(store, &r, r.b).await, 0);
    pool.tombstone(r.a).await;
    assert_eq!(
        ready(store, &r, r.b).await,
        1,
        "an erased member keeps nothing"
    );
    assert_eq!(next(store, &r, r.b).await, Some(kept));

    // Of the family that wrote the change the review reviews.
    let r = room(store, "family").await;
    let review = task(
        store,
        &r,
        "review",
        TaskAttributes {
            kind: TaskKind::Review,
            author_family: Some("anthropic".into()),
            ..kept_for(r.a, 1800)
        },
    )
    .await
    .expect("review thread");
    assert_eq!(ready(store, &r, r.b).await, 0);
    pool.usage(r.ws, review, r.a, "claude-sonnet-4").await;
    assert_eq!(ready(store, &r, r.a).await, 0, "a wrote it");
    assert_eq!(ready(store, &r, r.b).await, 1, "so b may review it");
    assert_eq!(next(store, &r, r.b).await, Some(review));
}

/// The preference is checked when it is set, and attributes set without it
/// clear it.
async fn a_preference_is_checked_when_set(store: &dyn Store) {
    let r = room(store, "checked").await;
    let other = room(store, "other-tenant").await;

    assert_invalid(
        task(store, &r, "stranger", kept_for(other.a, 1800)).await,
        "another workspace's member",
    );
    let nobody = MemberId(uuid::Uuid::now_v7());
    assert_invalid(
        task(store, &r, "nobody", kept_for(nobody, 1800)).await,
        "an id that names no member",
    );
    assert_invalid(
        task(
            store,
            &r,
            "half",
            TaskAttributes {
                preferred_claimant: Some(r.a),
                ..TaskAttributes::default()
            },
        )
        .await,
        "a preference without its end",
    );
    assert_invalid(
        task(store, &r, "endless", kept_for(r.a, 7200)).await,
        "a turn of two hours",
    );
    assert_eq!(ready(store, &r, r.b).await, 0, "no refused thread was made");

    let kept = task(store, &r, "kept", kept_for(r.a, 1800))
        .await
        .expect("kept thread");
    assert_invalid(
        store
            .set_thread_attributes(kept, kept_for(other.a, 1800))
            .await,
        "another workspace's member, set later",
    );
    assert_invalid(
        store
            .set_thread_attributes(kept, kept_for(nobody, 1800))
            .await,
        "an id that names no member, set later",
    );
    assert_invalid(
        store.set_thread_attributes(kept, kept_for(r.a, 7200)).await,
        "a turn of two hours, set later",
    );
    assert_eq!(next(store, &r, r.b).await, None, "still kept for a");

    let cleared = store
        .set_thread_attributes(kept, TaskAttributes::default())
        .await
        .expect("set without the preference");
    assert_eq!(cleared.preferred_claimant, None);
    assert_eq!(cleared.prefer_until, None);
    assert_eq!(
        next(store, &r, r.b).await,
        Some(kept),
        "the preference is gone"
    );
}

async fn run_suite(store: &dyn Store, pool: &Pool) {
    a_kept_thread_waits_for_its_member(store, pool).await;
    the_kept_thread_comes_first_for_its_member(store).await;
    a_member_who_may_not_take_it_holds_nothing(store, pool).await;
    a_preference_is_checked_when_set(store).await;
}

#[tokio::test]
async fn a_thread_is_kept_for_its_preferred_claimant_on_sqlite() {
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
async fn a_thread_is_kept_for_its_preferred_claimant_on_postgres() {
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
}
