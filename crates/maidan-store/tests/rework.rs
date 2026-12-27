//! What review sent back, and what review cost, is charged to the model and
//! effort of the claim whose work was read, on both backends. What cannot be
//! charged is listed with the reason, the two add up to the whole ledger, and
//! nothing crosses a workspace or names a task the reader may not read.

use chrono::{Duration, Utc};
use maidan_store::{prelude::*, run_postgres_migrations, run_sqlite_migrations};
use maidan_types::*;
use sqlx::postgres::PgPoolOptions;
use testcontainers::{runners::AsyncRunner, ImageExt};
use testcontainers_modules::postgres::Postgres;

const REPO: &str = "example/app";

struct Room {
    ws: WorkspaceId,
    channel: ChannelId,
    owner: MemberId,
    writer: MemberId,
    second: MemberId,
    reviewer: MemberId,
}

async fn channel(store: &dyn Store, ws: WorkspaceId, name: &str, private: bool) -> ChannelId {
    store
        .create_channel(NewChannel {
            workspace_id: ws,
            name: name.into(),
            topic: None,
            private,
        })
        .await
        .expect("channel")
        .id
}

async fn room(store: &dyn Store, name: &str) -> Room {
    let ws = store
        .create_workspace(NewWorkspace { name: name.into() })
        .await
        .expect("workspace")
        .id;
    let mut members = Vec::new();
    for handle in ["owner", "writer", "second", "reviewer"] {
        members.push(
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
        channel: channel(store, ws, "work", false).await,
        owner: members[0],
        writer: members[1],
        second: members[2],
        reviewer: members[3],
    }
}

/// A task in `channel`, under `parent` when it reviews another.
async fn task(
    store: &dyn Store,
    r: &Room,
    channel: ChannelId,
    title: &str,
    parent: Option<ThreadId>,
) -> ThreadId {
    let thread = store
        .create_thread(NewThread {
            channel_id: channel,
            parent_thread_id: parent,
            title: Some(title.into()),
            description: None,
            created_by: Some(r.owner),
        })
        .await
        .expect("thread")
        .id;
    store
        .set_thread_owner(thread, Some(r.owner))
        .await
        .expect("owner");
    thread
}

async fn review_task(store: &dyn Store, r: &Room, title: &str, of: Option<ThreadId>) -> ThreadId {
    let thread = task(store, r, r.channel, title, of).await;
    store
        .set_thread_attributes(
            thread,
            TaskAttributes {
                kind: TaskKind::Review,
                ..Default::default()
            },
        )
        .await
        .expect("review task");
    thread
}

async fn claim(store: &dyn Store, thread: ThreadId, by: MemberId) -> ClaimLeaseId {
    let held = store.claim_thread(thread, by).await.expect("claim").thread;
    assert_eq!(held.assignee_id, Some(by), "somebody else holds it");
    held.claim_lease_id.expect("lease")
}

async fn spend(
    store: &dyn Store,
    thread: ThreadId,
    by: MemberId,
    lease: ClaimLeaseId,
    (model, effort): (&str, &str),
    usd_micros: i64,
) {
    store
        .report_accounted_usage(&NewUsageLedgerEntry {
            usage_report_id: uuid::Uuid::now_v7(),
            thread_id: thread,
            reporter: by,
            claim_lease_id: lease,
            model: model.into(),
            tokens: TokenUsage {
                input: usd_micros,
                ..Default::default()
            },
            usd_micros,
            price_snapshot: PriceSnapshot {
                input_usd_micros_per_million: 1_000_000,
                ..Default::default()
            },
            turns: 1,
            evidence: UsageEvidence {
                effort: Some(effort.into()),
                ..Default::default()
            },
        })
        .await
        .expect("usage");
}

async fn hand_over(store: &dyn Store, r: &Room, thread: ThreadId) {
    store
        .transition_thread(thread, r.owner, maidan_fsm::ThreadAction::StartReview)
        .await
        .expect("in review");
}

async fn decide(store: &dyn Store, r: &Room, thread: ThreadId, decision: ReviewDecision) {
    store
        .submit_review(thread, r.reviewer, decision, None, None)
        .await
        .expect("verdict");
}

fn query(r: &Room) -> ReworkQuery {
    ReworkQuery {
        workspace_id: r.ws,
        reader: r.owner,
        since: None,
        until: None,
    }
}

async fn only_group(store: &dyn Store, r: &Room) -> ReworkGroup {
    let mut rework = store.rework(query(r)).await.expect("rework");
    assert_eq!((rework.groups.len(), rework.unattributed.len()), (1, 0));
    rework.groups.remove(0)
}

async fn each_round_is_charged_to_the_model_that_wrote_it(store: &dyn Store) {
    let r = room(store, "rework-rounds").await;
    let change = task(store, &r, r.channel, "serve the new page", None).await;
    store
        .set_thread_footprint(
            change,
            Some(Footprint {
                repo: REPO.into(),
                mode: FootprintMode::Exclusive,
                items: vec![FootprintItem {
                    kind: FootprintKind::Path,
                    value: "src/api/page.rs".into(),
                }],
            }),
        )
        .await
        .expect("footprint");

    let first = claim(store, change, r.writer).await;
    spend(store, change, r.writer, first, ("small", "low"), 100).await;
    hand_over(store, &r, change).await;
    let review = review_task(store, &r, "review the new page", Some(change)).await;
    let reading = claim(store, review, r.reviewer).await;
    spend(store, review, r.reviewer, reading, ("judge", "high"), 30).await;
    // A worker lets go once the work is handed over.
    store
        .release_claim(change, r.writer, first)
        .await
        .expect("release");
    decide(store, &r, change, ReviewDecision::RequestChanges).await;

    let second = claim(store, change, r.second).await;
    // The reviewer's last report comes after the next round has begun. It is
    // still about the first.
    spend(store, review, r.reviewer, reading, ("judge", "high"), 40).await;
    spend(store, change, r.second, second, ("big", "high"), 500).await;
    hand_over(store, &r, change).await;
    // A verdict given while the work is still held reads the claim of now.
    decide(store, &r, change, ReviewDecision::Approve).await;

    let rework = store.rework(query(&r)).await.expect("rework");
    assert!(!rework.truncated);
    assert_eq!(rework.unattributed, []);
    let group = |model: &str, effort: &str, sent_back, review, written| ReworkGroup {
        kind: "change".into(),
        repo: Some(REPO.into()),
        area: Some("src/api".into()),
        model: model.into(),
        effort: Some(effort.into()),
        rounds: 1,
        sent_back,
        review_usd_micros: review,
        written_usd_micros: written,
    };
    assert_eq!(
        rework.groups,
        [
            group("small", "low", 1, 70, 100),
            group("big", "high", 0, 0, 500),
        ]
    );

    // The window is when the review happened.
    for (since, until) in [
        (Some(Utc::now() + Duration::hours(1)), None),
        (None, Some(Utc::now() - Duration::hours(1))),
    ] {
        let empty = store
            .rework(ReworkQuery {
                since,
                until,
                ..query(&r)
            })
            .await
            .expect("window");
        assert_eq!((empty.groups, empty.unattributed), (vec![], vec![]));
    }
    let whole = store
        .rework(ReworkQuery {
            since: Some(Utc::now() - Duration::hours(1)),
            until: Some(Utc::now() + Duration::hours(1)),
            ..query(&r)
        })
        .await
        .expect("window");
    assert_eq!(whole.groups, rework.groups);

    // Another workspace holds none of it.
    let other = room(store, "rework-elsewhere").await;
    let elsewhere = store.rework(query(&other)).await.expect("other");
    assert_eq!((elsewhere.groups, elsewhere.unattributed), (vec![], vec![]));
}

/// A worker that keeps its claim through a send-back hands over twice.
async fn a_claim_held_through_a_send_back_wrote_two_rounds(store: &dyn Store) {
    let r = room(store, "rework-held").await;
    let change = task(store, &r, r.channel, "keep at it", None).await;
    let lease = claim(store, change, r.writer).await;
    spend(store, change, r.writer, lease, ("small", "low"), 10).await;
    hand_over(store, &r, change).await;
    decide(store, &r, change, ReviewDecision::RequestChanges).await;
    hand_over(store, &r, change).await;
    // The worker's own verdict decides nothing, and counts for nothing.
    store
        .submit_review(change, r.writer, ReviewDecision::RequestChanges, None, None)
        .await
        .expect("own verdict");
    let group = only_group(store, &r).await;
    assert_eq!((group.rounds, group.sent_back), (1, 1));
    decide(store, &r, change, ReviewDecision::Approve).await;
    let group = only_group(store, &r).await;
    assert_eq!((group.rounds, group.sent_back), (2, 1));
    assert_eq!(group.written_usd_micros, 10);
}

async fn what_cannot_be_charged_is_listed_with_the_reason(store: &dyn Store) {
    let r = room(store, "rework-unattributed").await;
    let unclaimed = task(store, &r, r.channel, "written by hand", None).await;
    hand_over(store, &r, unclaimed).await;
    decide(store, &r, unclaimed, ReviewDecision::RequestChanges).await;

    let silent = task(store, &r, r.channel, "reported nothing", None).await;
    claim(store, silent, r.writer).await;
    hand_over(store, &r, silent).await;
    decide(store, &r, silent, ReviewDecision::RequestChanges).await;

    let mixed = task(store, &r, r.channel, "wrote with two models", None).await;
    let lease = claim(store, mixed, r.writer).await;
    spend(store, mixed, r.writer, lease, ("small", "low"), 1).await;
    spend(store, mixed, r.writer, lease, ("big", "low"), 1).await;
    hand_over(store, &r, mixed).await;
    decide(store, &r, mixed, ReviewDecision::Approve).await;

    let stray = review_task(store, &r, "review something elsewhere", None).await;
    let lease = claim(store, stray, r.reviewer).await;
    spend(store, stray, r.reviewer, lease, ("judge", "high"), 25).await;

    // A private channel the reader is not in: counted, not named.
    let private = channel(store, r.ws, "quiet", true).await;
    let hidden = task(store, &r, private, "out of sight", None).await;
    hand_over(store, &r, hidden).await;
    decide(store, &r, hidden, ReviewDecision::RequestChanges).await;

    let rework = store
        .rework(ReworkQuery {
            reader: r.second,
            ..query(&r)
        })
        .await
        .expect("rework");
    assert_eq!(rework.groups, []);
    let mut listed: Vec<_> = rework
        .unattributed
        .iter()
        .map(|u| (u.reason, u.thread_id, u.sent_back, u.review_usd_micros))
        .collect();
    listed.sort_by_key(|(reason, thread, ..)| (*reason, thread.map(|t| t.0)));
    assert_eq!(
        listed,
        [
            (UnattributedReason::NoClaim, None, 1, 0),
            (UnattributedReason::NoClaim, Some(unclaimed), 1, 0),
            (UnattributedReason::NoUsage, Some(silent), 1, 0),
            (UnattributedReason::SeveralModels, Some(mixed), 0, 0),
            (UnattributedReason::NoChange, Some(stray), 0, 25),
        ]
    );
}

async fn run_suite(store: &dyn Store) {
    each_round_is_charged_to_the_model_that_wrote_it(store).await;
    a_claim_held_through_a_send_back_wrote_two_rounds(store).await;
    what_cannot_be_charged_is_listed_with_the_reason(store).await;
}

#[tokio::test]
async fn rework_is_charged_to_the_claim_that_was_read_on_sqlite() {
    let pool = maidan_search::sqlite_pool_options()
        .connect("sqlite::memory:")
        .await
        .expect("connect");
    sqlx::query("PRAGMA foreign_keys = ON")
        .execute(&pool)
        .await
        .expect("pragma");
    run_sqlite_migrations(&pool).await.expect("migrate");
    run_suite(&SqliteStore::for_tests(pool)).await;
}

#[tokio::test]
async fn rework_is_charged_to_the_claim_that_was_read_on_postgres() {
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
        .acquire_timeout(std::time::Duration::from_secs(15))
        .connect(&format!(
            "postgres://postgres:postgres@{host}:{port}/postgres"
        ))
        .await
        .expect("connect");
    run_postgres_migrations(&pool).await.expect("migrate");
    run_suite(&PostgresStore::for_tests(pool)).await;
}
