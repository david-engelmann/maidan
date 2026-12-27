//! A claim taken and released over REST reaches the trace exporter once, with
//! who held which task and how it ended, and so does one that ended without an
//! event of its own: a frozen member's.

use std::sync::{Arc, Mutex};

use maidan_artifacts::LocalFsStore;
use maidan_bus::InMemoryBus;
use maidan_server::{claim_spans, router, test_support::tenant, AppState};
use maidan_store::{prelude::*, run_sqlite_migrations};
use maidan_types::{ClaimEnd, EndedClaim, MemberKind, NewChannel, NewThread, ThreadId};
use serde_json::{json, Value};

async fn post(client: reqwest::Client, url: String, body: Value) -> Value {
    let res = client.post(&url).json(&body).send().await.unwrap();
    assert!(res.status().is_success(), "{url}: {}", res.status());
    res.json().await.unwrap_or(Value::Null)
}

/// What one sweep sends.
async fn swept(state: &AppState) -> Vec<EndedClaim> {
    let sent = Mutex::new(Vec::new());
    let count =
        claim_spans::sweep_once(state, |claim| sent.lock().unwrap().push(claim.clone())).await;
    let sent = sent.into_inner().unwrap();
    assert_eq!(sent.len(), count);
    sent
}

#[tokio::test]
async fn each_claim_that_ends_is_sent_once() {
    let pool = maidan_search::sqlite_pool_options()
        .connect("sqlite::memory:")
        .await
        .unwrap();
    sqlx::query("PRAGMA foreign_keys = ON")
        .execute(&pool)
        .await
        .unwrap();
    run_sqlite_migrations(&pool).await.unwrap();
    let store: Arc<dyn Store> = Arc::new(SqliteStore::for_tests(pool.clone()));
    let state = AppState::for_tests(
        store.clone(),
        Arc::new(LocalFsStore::new(tempfile::tempdir().unwrap().path())),
        Arc::new(InMemoryBus::with_capacity(64)),
        Arc::new(maidan_search::SqliteSearch::new(pool.clone())),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app = router(state.clone());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let home = tenant(store.as_ref(), "home").await;
    let seat = home.member(store.as_ref(), "seat", MemberKind::Agent).await;
    let channel = store
        .create_channel(NewChannel {
            workspace_id: home.workspace_id,
            name: "queue".into(),
            topic: None,
            private: false,
        })
        .await
        .unwrap();
    let task = |title: &'static str| {
        let store = state.store.clone();
        async move {
            store
                .create_thread(NewThread {
                    channel_id: channel.id,
                    parent_thread_id: None,
                    title: Some(title.into()),
                    description: None,
                    created_by: None,
                })
                .await
                .unwrap()
                .id
        }
    };
    let claim = |thread: ThreadId| {
        let url = format!("{base}/threads/{}/assignee/claim", thread.0);
        let seat = &seat;
        async move { post(seat.client(), url, json!({})).await["thread"]["claim_lease_id"].clone() }
    };

    let released = task("released").await;
    let lease = claim(released).await;
    assert_eq!(swept(&state).await, [], "it is still held");
    post(
        seat.client(),
        format!("{base}/threads/{}/claim/release", released.0),
        json!({ "claim_lease_id": lease }),
    )
    .await;
    let sent = swept(&state).await;
    assert_eq!(sent.len(), 1);
    assert_eq!(json!(sent[0].lease_id), lease);
    assert_eq!(
        (sent[0].thread_id, sent[0].member_id),
        (released, seat.member_id)
    );
    assert_eq!(sent[0].workspace_id, home.workspace_id);
    assert_eq!(sent[0].ended_as, ClaimEnd::Released);
    assert_eq!(swept(&state).await, [], "once");

    let frozen = task("frozen").await;
    let lease = claim(frozen).await;
    post(
        home.client(),
        format!("{base}/members/{}/freeze", seat.member_id.0),
        json!({}),
    )
    .await;
    let sent = swept(&state).await;
    assert_eq!(
        sent.len(),
        1,
        "a freeze says nothing about the task it frees"
    );
    assert_eq!(json!(sent[0].lease_id), lease);
}
