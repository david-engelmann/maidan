//! Advice at the land gate is kept as it was given, on both backends, and read
//! back beside what became of the hand-off it was given for: the review and
//! land-gate verdicts that followed, the checks on its commit, the merge and a
//! later revert. An answer about one commit is never credited with what
//! happened to another, and nobody is shown an answer about a thread they
//! cannot read.

use chrono::Utc;
use maidan_store::workspace_export::build_workspace_export;
use maidan_store::{prelude::*, run_postgres_migrations, run_sqlite_migrations};
use maidan_types::*;
use sqlx::postgres::PgPoolOptions;
use testcontainers::{runners::AsyncRunner, ImageExt};
use testcontainers_modules::postgres::Postgres;

const REPO: &str = "example/app";
const FIRST: &str = "1111111111111111111111111111111111111111";
const SECOND: &str = "2222222222222222222222222222222222222222";

struct Room {
    ws: WorkspaceId,
    channel: ChannelId,
    owner: MemberId,
    reviewer: MemberId,
    second_reviewer: MemberId,
    checker: MemberId,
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
    for handle in ["owner", "reviewer", "second", "checker"] {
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
    store
        .add_member_skill(members[3], LAND_GATE_SKILL)
        .await
        .expect("skill");
    Room {
        ws,
        channel: channel(store, ws, "work", false).await,
        owner: members[0],
        reviewer: members[1],
        second_reviewer: members[2],
        checker: members[3],
    }
}

async fn task(store: &dyn Store, r: &Room, channel: ChannelId, title: &str) -> ThreadId {
    let thread = store
        .create_thread(NewThread {
            channel_id: channel,
            parent_thread_id: None,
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

fn advice(r: &Room, thread: ThreadId, land: LandColor, head: Option<&str>) -> NewLandGateAdvice {
    NewLandGateAdvice {
        workspace_id: r.ws,
        thread_id: thread,
        provider: "typesafe".into(),
        model: "jev-1.14.0".into(),
        land,
        reasons: vec!["tests_not_reported".into()],
        answers: vec![
            LandGateAdviceAnswer {
                id: "done".into(),
                probability: Some(0.94),
                answer: "yes".into(),
                concern: false,
            },
            LandGateAdviceAnswer {
                id: "tests_passed".into(),
                probability: None,
                answer: "unsettled".into(),
                concern: true,
            },
        ],
        questions_sha256: "q".repeat(64),
        packet_sha256: "p".repeat(64),
        head: head.map(|sha| AdvisedHead {
            repo: REPO.into(),
            pull_number: 7,
            head_sha: sha.into(),
        }),
        key_source: "workspace".into(),
        input_tokens: 1118,
        output_tokens: 10,
        latency_ms: 148,
    }
}

async fn kept(store: &dyn Store, thread: ThreadId) -> Vec<LandGateAdviceRecord> {
    store.list_land_gate_advice(thread).await.expect("list")
}

async fn review(store: &dyn Store, thread: ThreadId, by: MemberId, decision: ReviewDecision) {
    store
        .submit_review(thread, by, decision, None, None)
        .await
        .expect("review");
}

/// What was answered comes back as it was, a question the provider declined
/// included, and says who asked and through whom.
async fn an_answer_is_kept_as_it_was_given(store: &dyn Store) {
    let r = room(store, "kept").await;
    let thread = task(store, &r, r.channel, "kept").await;
    let new = advice(&r, thread, LandColor::Amber, Some(FIRST));
    let first = store
        .record_land_gate_advice(new.clone())
        .await
        .expect("outside a request");
    let borrowed = Attribution {
        actor_id: r.checker,
        subject_id: r.reviewer,
        grant_id: Some(DelegationGrantId::new()),
    };
    let second = maidan_store::attribution::with_attribution(
        Some(borrowed),
        store.record_land_gate_advice(NewLandGateAdvice {
            head: None,
            land: LandColor::Green,
            reasons: Vec::new(),
            ..new.clone()
        }),
    )
    .await
    .expect("inside one");
    assert!(second > first, "ids increase");

    let rows = kept(store, thread).await;
    assert_eq!(
        rows.iter().map(|a| a.id).collect::<Vec<_>>(),
        [first, second]
    );
    let a = &rows[0];
    assert_eq!((a.asked_by, a.asked_actor_id), (None, None));
    assert_eq!(a.answers, new.answers);
    assert_eq!(a.reasons, new.reasons);
    assert_eq!(
        (a.provider.as_str(), a.model.as_str()),
        ("typesafe", "jev-1.14.0")
    );
    assert_eq!(a.land, LandColor::Amber);
    assert_eq!(
        (a.input_tokens, a.output_tokens, a.latency_ms),
        (1118, 10, 148)
    );
    assert_eq!(a.questions_sha256, new.questions_sha256);
    assert_eq!(a.packet_sha256, new.packet_sha256);
    assert_eq!(a.key_source, "workspace");
    assert_eq!(
        (a.repo.as_deref(), a.pull_number, a.head_sha.as_deref()),
        (Some(REPO), Some(7), Some(FIRST))
    );
    assert_eq!(a.outcome, LandGateAdviceOutcome::default());
    let b = &rows[1];
    assert_eq!(
        (b.asked_by, b.asked_actor_id),
        (Some(r.reviewer), Some(r.checker))
    );
    assert_eq!((b.repo.as_deref(), b.head_sha.as_deref()), (None, None));
}

/// With no pull request to name a commit, a hand-off ends when it is sent
/// back: what is said afterwards is about the next one.
async fn a_send_back_ends_the_hand_off(store: &dyn Store) {
    let r = room(store, "sent back").await;
    let thread = task(store, &r, r.channel, "sent back").await;
    review(store, thread, r.reviewer, ReviewDecision::Approve).await;
    store
        .set_land_gate_pointer(thread, r.checker, LandGateStatus::Fail, None, None)
        .await
        .expect("fail");
    store
        .record_land_gate_advice(advice(&r, thread, LandColor::Green, None))
        .await
        .expect("record");
    let outcome = kept(store, thread).await.remove(0).outcome;
    assert_eq!(
        (outcome.review, outcome.land_gate),
        (None, None),
        "both are from before the answer"
    );

    review(store, thread, r.reviewer, ReviewDecision::Approve).await;
    store
        .set_land_gate_pointer(
            thread,
            r.checker,
            LandGateStatus::Pass,
            None,
            Some(LandColor::Green),
        )
        .await
        .expect("pass");
    let outcome = kept(store, thread).await.remove(0).outcome;
    assert_eq!(outcome.review, Some(ReviewDecision::Approve));
    assert_eq!(outcome.land_gate, Some(LandGateStatus::Pass));
    assert!(outcome.reviewed_at.is_some() && outcome.land_gate_at.is_some());

    // A no on a task that is not in review sends nothing back.
    let no = ReviewDecision::RequestChanges;
    review(store, thread, r.second_reviewer, no).await;
    let outcome = kept(store, thread).await.remove(0).outcome;
    assert_eq!(
        outcome.review,
        Some(ReviewDecision::Approve),
        "a no that sent nothing back is not a send-back"
    );

    hand_over(store, &r, thread).await;
    review(store, thread, r.second_reviewer, no).await;
    store
        .record_land_gate_advice(advice(&r, thread, LandColor::Amber, None))
        .await
        .expect("record the next hand-off's");
    review(store, thread, r.second_reviewer, ReviewDecision::Approve).await;
    store
        .set_land_gate_pointer(thread, r.checker, LandGateStatus::Fail, None, None)
        .await
        .expect("fail");
    let rows = kept(store, thread).await;
    assert_eq!(
        (rows[0].outcome.review, rows[0].outcome.land_gate),
        (Some(ReviewDecision::RequestChanges), Some(LandGateStatus::Pass)),
        "one reviewer's send-back outweighs another's approval, and the later fail is the next hand-off's"
    );
    assert_eq!(
        (rows[1].outcome.review, rows[1].outcome.land_gate),
        (Some(ReviewDecision::Approve), Some(LandGateStatus::Fail))
    );
}

/// Put the task in review, where a no sends it back.
async fn hand_over(store: &dyn Store, r: &Room, thread: ThreadId) {
    store
        .transition_thread(thread, r.owner, maidan_fsm::ThreadAction::StartReview)
        .await
        .expect("in review");
}

/// The hand-off ends when the task is sent back, on whatever commit that was:
/// a gate that passes after it is not about the answer given before.
async fn a_send_back_on_a_later_commit_ends_the_hand_off_too(store: &dyn Store) {
    let r = room(store, "later commit").await;
    let thread = task(store, &r, r.channel, "later commit").await;
    store
        .register_change_pull(r.ws, thread, REPO, 7, None)
        .await
        .expect("track");
    for head in [FIRST, SECOND] {
        store
            .record_pull_ci(read(r.ws, head, CiStatus::Success))
            .await
            .expect("read");
        store
            .record_land_gate_advice(advice(&r, thread, LandColor::Green, Some(head)))
            .await
            .expect("record");
    }
    hand_over(store, &r, thread).await;
    review(store, thread, r.reviewer, ReviewDecision::RequestChanges).await;
    store
        .set_land_gate_pointer(thread, r.checker, LandGateStatus::Fail, None, None)
        .await
        .expect("fail");
    let of: Vec<_> = kept(store, thread)
        .await
        .iter()
        .map(|a| (a.outcome.review, a.outcome.land_gate))
        .collect();
    assert_eq!(
        of,
        [(None, None), (Some(ReviewDecision::RequestChanges), None)],
        "the no is about the second commit, and it ended the hand-off of both"
    );
}

fn read(ws: WorkspaceId, head: &str, status: CiStatus) -> NewPullCi {
    NewPullCi {
        workspace_id: ws,
        repo: REPO.into(),
        pull_number: 7,
        head_sha: head.into(),
        status,
        failing_jobs: if status == CiStatus::Failure {
            vec!["unit tests".into()]
        } else {
            Vec::new()
        },
        unproven: None,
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
    }
}

/// Two answers about one pull request, a push between them. Each gets the
/// checks, the verdict, the merge and the revert of its own commit.
async fn an_answer_is_read_against_its_own_commit(store: &dyn Store) {
    let r = room(store, "commits").await;
    let thread = task(store, &r, r.channel, "commits").await;
    store
        .register_change_pull(r.ws, thread, REPO, 7, None)
        .await
        .expect("track");
    store
        .record_pull_ci(read(r.ws, FIRST, CiStatus::Pending))
        .await
        .expect("read");
    store
        .record_land_gate_advice(advice(&r, thread, LandColor::Green, Some(FIRST)))
        .await
        .expect("record");
    assert_eq!(
        kept(store, thread).await[0].outcome.ci,
        Some(CiStatus::Pending),
        "as they stand while the commit is the head"
    );
    store
        .record_pull_ci(read(r.ws, FIRST, CiStatus::Failure))
        .await
        .expect("read");
    store
        .record_pull_ci(read(r.ws, FIRST, CiStatus::Success))
        .await
        .expect("a rerun");
    store
        .record_pull_ci(read(r.ws, SECOND, CiStatus::Success))
        .await
        .expect("a push");
    store
        .record_land_gate_advice(advice(&r, thread, LandColor::Green, Some(SECOND)))
        .await
        .expect("record");
    review(store, thread, r.reviewer, ReviewDecision::Approve).await;
    let now = Utc::now();
    store
        .close_change_pull(r.ws, REPO, 7, Some(now), Some(SECOND), now)
        .await
        .expect("merge");
    let rows = kept(store, thread).await;
    assert_eq!(
        rows[0].outcome,
        LandGateAdviceOutcome {
            ci: Some(CiStatus::Success),
            ..Default::default()
        },
        "the first commit passed when its checks ran again, and the approval and the merge are the second's"
    );
    let of_second = &rows[1].outcome;
    assert_eq!(of_second.ci, Some(CiStatus::Success));
    assert_eq!(of_second.review, Some(ReviewDecision::Approve));
    assert!(of_second.merged_at.is_some());
    assert_eq!(of_second.reverted_at, None);

    store
        .record_change_outcome(
            r.ws,
            REPO,
            7,
            &MergedOutcome {
                merge_commit_sha: Some(SECOND.into()),
                reverted_at: Some(now),
                revert_ref: Some("#8".into()),
                ..Default::default()
            },
            now,
        )
        .await
        .expect("a revert");
    let rows = kept(store, thread).await;
    assert_eq!(rows[0].outcome.reverted_at, None);
    assert!(rows[1].outcome.reverted_at.is_some());
}

/// The workspace's history holds its own threads only, and of those only the
/// ones the reader may open. It is read a page at a time.
async fn a_reader_sees_only_answers_on_threads_they_can_open(store: &dyn Store) {
    let r = room(store, "readers").await;
    let other = room(store, "another workspace").await;
    let private = channel(store, r.ws, "private", true).await;
    store
        .add_channel_member(private, r.owner, ChannelMemberRole::Member)
        .await
        .expect("join");
    let mut ids = Vec::new();
    for (i, channel) in [r.channel, private, r.channel].into_iter().enumerate() {
        let thread = task(store, &r, channel, &format!("task {i}")).await;
        ids.push(
            store
                .record_land_gate_advice(advice(&r, thread, LandColor::Red, None))
                .await
                .expect("record"),
        );
    }
    let theirs = task(store, &other, other.channel, "theirs").await;
    store
        .record_land_gate_advice(advice(&other, theirs, LandColor::Red, None))
        .await
        .expect("record");
    let page = |reader: MemberId, after: i64, limit: i64| async move {
        store
            .page_land_gate_advice(r.ws, reader, after, limit)
            .await
            .expect("page")
            .iter()
            .map(|a| a.id)
            .collect::<Vec<_>>()
    };
    assert_eq!(page(r.owner, 0, 100).await, ids);
    assert_eq!(page(r.reviewer, 0, 100).await, [ids[0], ids[2]]);
    assert_eq!(page(r.reviewer, 0, 1).await, [ids[0]]);
    assert_eq!(page(r.reviewer, ids[0], 1).await, [ids[2]]);
    assert_eq!(
        page(other.owner, 0, 100).await,
        [] as [i64; 0],
        "a stranger"
    );
}

/// The history leaves with the workspace, both ways: an export carries it and
/// an erase takes it.
async fn it_is_exported_and_erased_with_the_workspace(store: &dyn Store) {
    let r = room(store, "leaving").await;
    let thread = task(store, &r, r.channel, "leaving").await;
    let id = store
        .record_land_gate_advice(advice(&r, thread, LandColor::Green, None))
        .await
        .expect("record");
    let export = build_workspace_export(store, r.ws).await.expect("export");
    assert_eq!(
        export
            .land_gate_advice
            .iter()
            .map(|a| a.id)
            .collect::<Vec<_>>(),
        [id]
    );
    store.erase_workspace(r.ws).await.expect("erase");
    assert_eq!(kept(store, thread).await, []);
}

async fn run_suite(store: &dyn Store) {
    an_answer_is_kept_as_it_was_given(store).await;
    a_send_back_ends_the_hand_off(store).await;
    a_send_back_on_a_later_commit_ends_the_hand_off_too(store).await;
    an_answer_is_read_against_its_own_commit(store).await;
    a_reader_sees_only_answers_on_threads_they_can_open(store).await;
    it_is_exported_and_erased_with_the_workspace(store).await;
}

#[tokio::test]
async fn advice_is_kept_and_read_beside_what_became_of_it_on_sqlite() {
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
async fn advice_is_kept_and_read_beside_what_became_of_it_on_postgres() {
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
