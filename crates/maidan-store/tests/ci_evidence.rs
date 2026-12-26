//! The checks on what a task delivers, as evidence, on both backends (Open
//! Work, Next 55). A hand-off pins how they stood. When they end while the
//! change is in review, the reviewers are handed what they said, and nothing
//! else about the evidence moves.

use chrono::Utc;
use maidan_fsm::ThreadAction;
use maidan_store::test_support::SetResultClaiming;
use maidan_store::{prelude::*, run_postgres_migrations, run_sqlite_migrations};
use maidan_types::*;
use serde_json::json;
use sqlx::postgres::PgPoolOptions;
use testcontainers::{runners::AsyncRunner, ImageExt};
use testcontainers_modules::postgres::Postgres;

const REPO: &str = "acme/app";
const FIRST: &str = "1111111111111111111111111111111111111111";
const SECOND: &str = "2222222222222222222222222222222222222222";

struct Change {
    ws: WorkspaceId,
    thread: ThreadId,
    worker: MemberId,
    reviewer: MemberId,
    second_reviewer: MemberId,
}

/// A task with a result and pull request 7, which needs one approval.
async fn change(store: &dyn Store, name: &str) -> Change {
    let ws = store
        .create_workspace(NewWorkspace { name: name.into() })
        .await
        .expect("workspace")
        .id;
    let mut members = Vec::new();
    for handle in ["worker", "reviewer", "second"] {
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
    let channel = store
        .create_channel(NewChannel {
            workspace_id: ws,
            name: "work".into(),
            topic: None,
            private: false,
        })
        .await
        .expect("channel")
        .id;
    let thread = store
        .create_thread(NewThread {
            channel_id: channel,
            parent_thread_id: None,
            title: Some(name.into()),
            description: None,
            created_by: None,
        })
        .await
        .expect("thread")
        .id;
    store
        .set_review_requirement(thread, 1)
        .await
        .expect("requirement");
    store.claim_thread(thread, members[0]).await.expect("claim");
    store
        .set_thread_result_claiming(thread, members[0], &json!({"tests": "pass"}))
        .await
        .expect("result");
    store
        .register_change_pull(ws, thread, REPO, 7, None)
        .await
        .expect("track");
    Change {
        ws,
        thread,
        worker: members[0],
        reviewer: members[1],
        second_reviewer: members[2],
    }
}

impl Change {
    async fn read_pull(
        &self,
        store: &dyn Store,
        pull_number: i64,
        head: &str,
        status: CiStatus,
        unproven: Option<CiUnproven>,
    ) {
        store
            .record_pull_ci(NewPullCi {
                workspace_id: self.ws,
                repo: REPO.into(),
                pull_number,
                head_sha: head.into(),
                status,
                failing_jobs: if status == CiStatus::Failure {
                    vec!["unit tests".into()]
                } else {
                    Vec::new()
                },
                unproven,
                log_tail: None,
                finished: status != CiStatus::Pending,
                merge_state: None,
                unresolved_threads: 0,
                unresolved_thread_links: Vec::new(),
                missing_checks: Vec::new(),
                gate_reasons: None,
                merge_queue: None,
                head_ahead: true,
                reviews: Vec::new(),
            })
            .await
            .expect("read");
    }

    async fn read(&self, store: &dyn Store, head: &str, status: CiStatus) {
        self.read_pull(store, 7, head, status, None).await;
    }

    async fn hand_over(&self, store: &dyn Store) -> ReviewPacket {
        store
            .transition_thread(self.thread, self.worker, ThreadAction::StartReview)
            .await
            .expect("start review");
        self.shown(store).await
    }

    /// What the current review is shown.
    async fn shown(&self, store: &dyn Store) -> ReviewPacket {
        store
            .latest_review_packet(self.thread)
            .await
            .expect("read")
            .expect("a packet")
    }

    async fn packets(&self, store: &dyn Store) -> usize {
        store
            .list_review_packets(self.thread)
            .await
            .expect("packets")
            .len()
    }

    async fn approve(&self, store: &dyn Store, by: MemberId, root: &str) -> Result<(), StoreError> {
        store
            .submit_review(self.thread, by, ReviewDecision::Approve, None, Some(root))
            .await
            .map(|_| ())
    }

    async fn approvals(&self, store: &dyn Store) -> i64 {
        store
            .review_status(self.thread)
            .await
            .expect("status")
            .approvals
    }
}

fn tier_of_the_checks(packet: &ReviewPacket) -> Option<AttestationTier> {
    let ci: Vec<_> = packet
        .manifest
        .attestations
        .iter()
        .filter(|a| a.kind == EvidenceKind::Ci)
        .collect();
    assert!(ci.len() <= 1, "one attestation for all of them: {ci:?}");
    ci.first().map(|a| a.tier)
}

/// The review is handed checks still running, and then what they said. An
/// approval of what it was shown before they ended is refused.
async fn checks_that_pass_during_a_review_are_put_in_front_of_it(store: &dyn Store) {
    let c = change(store, "passing").await;
    c.read(store, FIRST, CiStatus::Pending).await;
    let before = c.hand_over(store).await;
    assert_eq!(before.manifest.ci.len(), 1);
    assert_eq!(
        (
            before.manifest.ci[0].head_sha.as_str(),
            before.manifest.ci[0].status
        ),
        (FIRST, CiStatus::Pending)
    );
    assert_eq!(tier_of_the_checks(&before), None);
    assert!(before.self_reported_only && !before.after_checks);
    c.read(store, FIRST, CiStatus::Pending).await;
    assert_eq!(c.packets(store).await, 1, "nothing ended");

    c.read(store, FIRST, CiStatus::Success).await;
    let after = c.shown(store).await;
    assert!(after.after_checks);
    assert_ne!(after.evidence_root, before.evidence_root);
    assert_eq!(after.evidence_root, after.manifest.root().expect("root"));
    assert_eq!(tier_of_the_checks(&after), Some(AttestationTier::Verified));
    assert!(!after.self_reported_only);
    assert_eq!(
        (after.requested_by, after.thread_version),
        (before.requested_by, before.thread_version)
    );
    assert!(after.manifest.same_evidence(&before.manifest));
    c.read(store, FIRST, CiStatus::Success).await;
    assert_eq!(c.packets(store).await, 2, "said once");

    let stale = c
        .approve(store, c.reviewer, &before.evidence_root)
        .await
        .expect_err("the review was handed something else since");
    assert!(stale.to_string().contains("stale evidence"), "{stale}");
    c.approve(store, c.reviewer, &after.evidence_root)
        .await
        .expect("approve");
    store
        .transition_thread(c.thread, c.reviewer, ThreadAction::Close)
        .await
        .expect("the approval counts");
}

/// An approval names the packet it was given on, so the packet stays while
/// the approval stands: checks that end later void nothing. Only an approval
/// that counts does that, not the worker's own.
async fn a_standing_approval_keeps_its_packet(store: &dyn Store) {
    let c = change(store, "approved").await;
    c.read(store, FIRST, CiStatus::Pending).await;
    let handed = c.hand_over(store).await;
    c.approve(store, c.worker, &handed.evidence_root)
        .await
        .expect("a verdict that never counts");
    c.read(store, FIRST, CiStatus::Failure).await;
    let failed = c.shown(store).await;
    assert_eq!(failed.manifest.ci[0].status, CiStatus::Failure);
    assert_eq!(failed.manifest.ci[0].failing_jobs, ["unit tests"]);
    assert_eq!(
        tier_of_the_checks(&failed),
        None,
        "a failure vouches for nothing"
    );

    c.approve(store, c.second_reviewer, &failed.evidence_root)
        .await
        .expect("approve");
    c.read(store, FIRST, CiStatus::Success).await;
    assert_eq!(c.shown(store).await, failed);
    assert_eq!(c.approvals(store).await, 1);

    // A push dismisses it, and then nothing holds the packet in place.
    c.read(store, SECOND, CiStatus::Pending).await;
    assert_eq!(c.approvals(store).await, 0);
    assert_eq!(c.shown(store).await, failed, "the new checks still run");
    c.read(store, SECOND, CiStatus::Success).await;
    let pushed = c.shown(store).await;
    assert_eq!(pushed.manifest.ci[0].head_sha, SECOND);
    assert!(pushed.after_checks);
}

/// A result changed after the hand-off is not slipped into the review by a
/// check finishing: the packet keeps what was handed over, and the approval
/// is refused as before.
async fn a_check_that_ends_takes_up_no_other_change(store: &dyn Store) {
    let c = change(store, "changed").await;
    c.read(store, FIRST, CiStatus::Pending).await;
    let handed = c.hand_over(store).await;
    store
        .set_thread_result_claiming(c.thread, c.worker, &json!({"tests": "never ran"}))
        .await
        .expect("another result");
    c.read(store, FIRST, CiStatus::Success).await;
    let after = c.shown(store).await;
    assert_eq!(after.manifest.result, handed.manifest.result);
    let refused = c
        .approve(store, c.reviewer, &after.evidence_root)
        .await
        .expect_err("the result is not the one handed over");
    assert!(
        refused.to_string().contains("evidence changed"),
        "{refused}"
    );
}

/// Passing checks the change could have made pass are the work's own account
/// until a read finds nothing to doubt. A doubt that arrives later, as when
/// the base branch edits its workflows, reopens nothing.
async fn a_doubted_success_is_the_works_own_account(store: &dyn Store) {
    let c = change(store, "doubted").await;
    let doubt = Some(CiUnproven::WorkflowsDiffer);
    c.read_pull(store, 7, FIRST, CiStatus::Success, doubt).await;
    let handed = c.hand_over(store).await;
    assert_eq!(handed.manifest.ci[0].unproven, doubt);
    assert_eq!(
        tier_of_the_checks(&handed),
        Some(AttestationTier::SelfReported)
    );
    assert!(handed.self_reported_only);
    let listed = store.list_thread_pull_ci(c.thread).await.expect("list");
    assert_eq!(listed[0].unproven, doubt);

    c.read(store, FIRST, CiStatus::Success).await;
    let cleared = c.shown(store).await;
    assert_eq!(
        tier_of_the_checks(&cleared),
        Some(AttestationTier::Verified)
    );
    c.read_pull(store, 7, FIRST, CiStatus::Success, doubt).await;
    assert_eq!(c.shown(store).await, cleared);

    // The migration doubts every reading it finds, whatever that one said.
    c.read_pull(store, 7, SECOND, CiStatus::Pending, doubt)
        .await;
    let listed = store.list_thread_pull_ci(c.thread).await.expect("list");
    assert_eq!(listed[0].unproven, None, "only a success can be doubted");
    let delivered = store.list_delivered_ci(c.thread).await.expect("delivered");
    assert_eq!(delivered[0].unproven, None);
}

/// Every open pull request the task delivers counts, and one failing or
/// running keeps the others from vouching for it. One it only watches is
/// somebody else's, and a closed one is not what is under review.
async fn only_what_the_task_delivers_is_its_evidence(store: &dyn Store) {
    let c = change(store, "several").await;
    store
        .register_change_pull(c.ws, c.thread, REPO, 8, None)
        .await
        .expect("a second pull request");
    let numbers = |ci: &[CiEvidence]| ci.iter().map(|c| c.pull_number).collect::<Vec<_>>();
    c.read(store, FIRST, CiStatus::Success).await;
    let handed = c.hand_over(store).await;
    assert_eq!(numbers(&handed.manifest.ci), [7, 8]);
    assert_eq!(handed.manifest.ci[1].status, CiStatus::Unreadable);
    assert_eq!(tier_of_the_checks(&handed), None, "nobody has read one yet");
    c.read_pull(store, 8, SECOND, CiStatus::Pending, None).await;
    assert_eq!(
        tier_of_the_checks(&c.shown(store).await),
        None,
        "one still runs"
    );
    c.read_pull(store, 8, SECOND, CiStatus::Success, None).await;
    assert_eq!(
        tier_of_the_checks(&c.shown(store).await),
        Some(AttestationTier::Verified)
    );
    let delivered =
        || async { numbers(&store.list_delivered_ci(c.thread).await.expect("delivered")) };
    assert_eq!(delivered().await, [7, 8]);

    let now = Utc::now();
    store
        .close_change_pull(c.ws, REPO, 8, None, None, now)
        .await
        .expect("closed without merging");
    assert_eq!(delivered().await, [7]);

    store
        .watch_change_pull(c.ws, c.thread, REPO, 9)
        .await
        .expect("watch");
    c.read_pull(store, 9, SECOND, CiStatus::Failure, None).await;
    assert_eq!(delivered().await, [7]);
    assert_eq!(
        store
            .list_thread_pull_ci(c.thread)
            .await
            .expect("listed")
            .len(),
        3,
        "the thread still lists all three"
    );
}

/// Checks that end on a task nobody is reviewing write no packet, and the
/// next hand-off pins them as they stand.
async fn a_task_not_in_review_is_handed_nothing(store: &dyn Store) {
    let c = change(store, "working").await;
    c.read(store, FIRST, CiStatus::Success).await;
    assert_eq!(c.packets(store).await, 0);
    let handed = c.hand_over(store).await;
    assert_eq!(tier_of_the_checks(&handed), Some(AttestationTier::Verified));
    assert!(!handed.after_checks);
    store
        .submit_review(
            c.thread,
            c.reviewer,
            ReviewDecision::RequestChanges,
            Some("rename it"),
            Some(&handed.evidence_root),
        )
        .await
        .expect("sent back");
    c.read(store, SECOND, CiStatus::Failure).await;
    assert_eq!(c.packets(store).await, 1);
}

async fn run_suite(store: &dyn Store) {
    checks_that_pass_during_a_review_are_put_in_front_of_it(store).await;
    a_standing_approval_keeps_its_packet(store).await;
    a_check_that_ends_takes_up_no_other_change(store).await;
    a_doubted_success_is_the_works_own_account(store).await;
    only_what_the_task_delivers_is_its_evidence(store).await;
    a_task_not_in_review_is_handed_nothing(store).await;
}

#[tokio::test]
async fn the_checks_on_a_delivered_commit_are_evidence_on_sqlite() {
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
async fn the_checks_on_a_delivered_commit_are_evidence_on_postgres() {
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
