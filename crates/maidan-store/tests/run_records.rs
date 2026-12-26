//! What an agent did under a claim, kept beside the claim (Next 63), on both
//! backends: only where the workspace turned it on, only by whoever
//! held the claim, once, and readable only by whoever may read the thread.

use std::time::Duration;

use maidan_store::{prelude::*, run_postgres_migrations, run_sqlite_migrations, StoreError};
use maidan_types::*;
use sqlx::postgres::PgPoolOptions;
use testcontainers::{runners::AsyncRunner, ImageExt};
use testcontainers_modules::postgres::Postgres;

struct Room {
    workspace: WorkspaceId,
    channel: ChannelId,
    a: MemberId,
    b: MemberId,
}

impl Room {
    async fn new(store: &dyn Store, name: &str, private: bool) -> Self {
        let workspace = store
            .create_workspace(NewWorkspace { name: name.into() })
            .await
            .expect("workspace")
            .id;
        let channel = store
            .create_channel(NewChannel {
                workspace_id: workspace,
                name: "queue".into(),
                topic: None,
                private,
            })
            .await
            .expect("channel")
            .id;
        let mut seats = Vec::new();
        for handle in ["a", "b"] {
            let seat = store
                .create_member(NewMember {
                    workspace_id: workspace,
                    handle: handle.into(),
                    display_name: None,
                    kind: MemberKind::Agent,
                })
                .await
                .expect("member");
            seats.push(seat.id);
        }
        Self {
            workspace,
            channel,
            a: seats[0],
            b: seats[1],
        }
    }

    async fn turn(&self, store: &dyn Store, enabled: bool) {
        let audit = NewAuditEvent {
            scope: AuditScope::Workspace(self.workspace),
            actor_id: None,
            action: "workspace.run_records.set".into(),
            target_kind: None,
            target_id: None,
            metadata: serde_json::json!({}),
        };
        store
            .set_workspace_run_records(self.workspace, WorkspaceRunRecords { enabled }, audit)
            .await
            .expect("set");
        let read = store.workspace_run_records(self.workspace).await;
        assert_eq!(read.expect("read").enabled, enabled);
    }

    async fn task(&self, store: &dyn Store) -> ThreadId {
        store
            .create_thread(NewThread {
                channel_id: self.channel,
                parent_thread_id: None,
                title: Some("task".into()),
                description: None,
                created_by: None,
            })
            .await
            .expect("thread")
            .id
    }
}

async fn claim(store: &dyn Store, thread: ThreadId, who: MemberId) -> ClaimLeaseId {
    let (won, _) = store
        .claim_thread_with_event(thread, who)
        .await
        .expect("claim");
    won.thread.claim_lease_id.expect("a token")
}

/// Keep a transcript whose bytes hash to `sha` repeated.
async fn keep(
    store: &dyn Store,
    thread: ThreadId,
    who: MemberId,
    lease: ClaimLeaseId,
    sha: &str,
) -> Result<RunRecord, StoreError> {
    let transcript = NewArtifact {
        sha256: sha.repeat(32),
        size_bytes: 12,
        mime_type: Some("text/plain".into()),
        filename: Some("run.txt".into()),
        kind: ArtifactKind::Transcript,
        uploaded_by: Some(who),
    };
    store.keep_run_record(thread, who, lease, transcript).await
}

fn off<T: std::fmt::Debug>(answer: Result<T, StoreError>) {
    assert!(
        matches!(&answer, Err(StoreError::Conflict(why)) if why == maidan_store::RUN_RECORDS_OFF),
        "{answer:?}"
    );
}

async fn only_a_workspace_that_asked_keeps_any(store: &dyn Store) {
    let r = Room::new(store, "asked", false).await;
    let other = Room::new(store, "did not", false).await;
    let thread = r.task(store).await;
    let lease = claim(store, thread, r.a).await;
    assert!(
        !store
            .workspace_run_records(r.workspace)
            .await
            .unwrap()
            .enabled
    );
    other.turn(store, true).await;
    off(keep(store, thread, r.a, lease, "a0").await);
    let held = store
        .artifact_ref_exists(r.workspace, &"a0".repeat(32))
        .await;
    assert!(!held.unwrap(), "a refusal keeps nothing");
    r.turn(store, true).await;
    keep(store, thread, r.a, lease, "a0").await.expect("kept");
    r.turn(store, false).await;
    let runs = store.list_thread_runs(thread).await.unwrap();
    assert!(runs[0].record.is_some(), "one kept before stays");
}

async fn a_claims_holder_keeps_one_transcript_of_it(store: &dyn Store) {
    let r = Room::new(store, "holder", false).await;
    r.turn(store, true).await;
    let thread = r.task(store).await;
    let first = claim(store, thread, r.a).await;
    // It let go of the claim itself, and then its output ended.
    store
        .release_claim_with_event(thread, r.a, first, None)
        .await
        .expect("release");
    let kept = keep(store, thread, r.a, first, "b1").await.expect("kept");
    assert_eq!(
        (kept.sha256.as_str(), kept.size_bytes),
        (&*"b1".repeat(32), 12)
    );
    let again = keep(store, thread, r.a, first, "b1").await;
    assert_eq!(again.expect("a retry"), kept);
    let second = keep(store, thread, r.a, first, "b2").await;
    assert!(matches!(second, Err(StoreError::Conflict(_))), "{second:?}");
    let replaced = store
        .artifact_ref_exists(r.workspace, &"b2".repeat(32))
        .await;
    assert!(!replaced.unwrap(), "a refusal keeps nothing");

    let next = claim(store, thread, r.b).await;
    let elsewhere = r.task(store).await;
    for (on, who, lease) in [
        (thread, r.a, next),
        (thread, r.b, first),
        (elsewhere, r.a, first),
    ] {
        let not_theirs = keep(store, on, who, lease, "b3").await;
        assert!(
            matches!(not_theirs, Err(StoreError::ClaimLost(_))),
            "{not_theirs:?}"
        );
    }

    let runs = store.list_thread_runs(thread).await.expect("runs");
    assert_eq!(runs.len(), 2);
    assert_eq!((runs[0].member_id, runs[0].ended_at), (r.b, None));
    assert_eq!((runs[0].ended_as, &runs[0].record), (None, &None));
    assert_eq!(runs[1].member_id, r.a);
    assert_eq!(runs[1].ended_as, Some(ClaimEnd::Released));
    assert!(runs[1].ended_at.expect("ended") >= runs[1].claimed_at);
    assert_eq!(runs[1].record.as_ref(), Some(&kept));
}

async fn erasing_the_transcript_ends_the_record(store: &dyn Store) {
    let r = Room::new(store, "erase", false).await;
    let other = Room::new(store, "same words", false).await;
    let mut threads = Vec::new();
    for room in [&r, &other] {
        room.turn(store, true).await;
        let thread = room.task(store).await;
        let lease = claim(store, thread, room.a).await;
        keep(store, thread, room.a, lease, "c1")
            .await
            .expect("kept");
        threads.push(thread);
    }
    let workspace = r.workspace;
    store
        .erase_artifact_audited(
            workspace,
            &"c1".repeat(32),
            Box::new(move |_| NewAuditEvent {
                scope: AuditScope::Workspace(workspace),
                actor_id: None,
                action: "artifact.erase".into(),
                target_kind: None,
                target_id: None,
                metadata: serde_json::json!({}),
            }),
        )
        .await
        .expect("erase");
    for (thread, kept) in threads.into_iter().zip([false, true]) {
        let runs = store.list_thread_runs(thread).await.expect("runs");
        assert_eq!(runs[0].record.is_some(), kept, "each workspace's own");
    }
}

async fn a_private_threads_transcript_is_private(store: &dyn Store) {
    let r = Room::new(store, "private", true).await;
    r.turn(store, true).await;
    let thread = r.task(store).await;
    let lease = claim(store, thread, r.a).await;
    keep(store, thread, r.a, lease, "d1").await.expect("kept");
    for (reader, reads) in [(r.a, true), (r.b, false)] {
        let visible = store
            .artifact_visible_to(r.workspace, reader, &"d1".repeat(32))
            .await;
        assert_eq!(visible.expect("read"), reads);
    }
    let open = Room::new(store, "open", false).await;
    open.turn(store, true).await;
    let thread = open.task(store).await;
    let lease = claim(store, thread, open.a).await;
    keep(store, thread, open.a, lease, "d2")
        .await
        .expect("kept");
    let visible = store
        .artifact_visible_to(open.workspace, open.b, &"d2".repeat(32))
        .await;
    assert!(
        visible.expect("read"),
        "a public channel's is the workspace's"
    );
}

async fn run_suite(store: &dyn Store) {
    only_a_workspace_that_asked_keeps_any(store).await;
    a_claims_holder_keeps_one_transcript_of_it(store).await;
    erasing_the_transcript_ends_the_record(store).await;
    a_private_threads_transcript_is_private(store).await;
}

#[tokio::test]
async fn a_run_is_recorded_for_its_claim_on_sqlite() {
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .expect("sqlite");
    sqlx::query("PRAGMA foreign_keys = ON")
        .execute(&pool)
        .await
        .expect("foreign keys");
    run_sqlite_migrations(&pool).await.expect("migrate");
    run_suite(&SqliteStore::for_tests(pool)).await;
}

#[tokio::test]
async fn a_run_is_recorded_for_its_claim_on_postgres() {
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
    let host = container.get_host().await.expect("container host");
    let port = container
        .get_host_port_ipv4(5432)
        .await
        .expect("container port");
    let pool = PgPoolOptions::new()
        .max_connections(4)
        .acquire_timeout(Duration::from_secs(15))
        .connect(&format!(
            "postgres://postgres:postgres@{host}:{port}/postgres"
        ))
        .await
        .expect("connect");
    run_postgres_migrations(&pool).await.expect("migrate");
    run_suite(&PostgresStore::for_tests(pool)).await;
}
