//! `release_claim` with `decline: "no_capacity"`, over REST and over MCP: a
//! claimant whose quota ran out lets go of its task and is offered nothing
//! until the time it names, while another member is handed the task at once.
//! The release takes a reason and a time and nothing else, so no account name
//! or credential can travel in it.

use std::{net::SocketAddr, sync::Arc};

use chrono::{Duration, Utc};
use maidan_artifacts::LocalFsStore;
use maidan_bus::InMemoryBus;
use maidan_server::{
    router,
    test_support::{tenant, Caller, Tenant},
    AppState,
};
use maidan_store::{prelude::*, run_sqlite_migrations};
use maidan_types::{ChannelId, MemberKind, NewChannel, NewThread, ThreadId};
use reqwest::StatusCode;
use serde_json::{json, Value};

struct Room {
    base: String,
    store: Arc<dyn Store>,
    tenant: Tenant,
    channel: ChannelId,
    a: Caller,
    b: Caller,
}

async fn room() -> Room {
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
        Arc::new(InMemoryBus::new()),
        Arc::new(maidan_search::SqliteSearch::new(pool)),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr: SocketAddr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, router(state)).await.unwrap() });

    let tenant = tenant(store.as_ref(), "seats").await;
    let channel = store
        .create_channel(NewChannel {
            workspace_id: tenant.workspace_id,
            name: "queue".into(),
            topic: None,
            private: false,
        })
        .await
        .unwrap()
        .id;
    let a = tenant.member(store.as_ref(), "a", MemberKind::Agent).await;
    let b = tenant.member(store.as_ref(), "b", MemberKind::Agent).await;
    Room {
        base: format!("http://{addr}"),
        store,
        tenant,
        channel,
        a,
        b,
    }
}

impl Room {
    async fn task(&self, title: &str) -> ThreadId {
        self.store
            .create_thread(NewThread {
                channel_id: self.channel,
                parent_thread_id: None,
                title: Some(title.into()),
                description: None,
                created_by: None,
            })
            .await
            .unwrap()
            .id
    }

    /// The task `who` is handed next, `Null` when there is none.
    async fn next(&self, who: &Caller) -> Value {
        let res = who
            .client()
            .post(format!(
                "{}/channels/{}/threads/claim-next",
                self.base, self.channel.0
            ))
            .json(&json!({ "lease_secs": 600 }))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        res.json().await.unwrap()
    }

    /// `POST /threads/{id}/claim/release` with `extra` beside the token.
    async fn release(&self, who: &Caller, held: &Value, extra: Value) -> (StatusCode, Value) {
        let mut body = json!({ "claim_lease_id": held["claim_lease_id"] });
        for (key, value) in extra.as_object().unwrap() {
            body[key] = value.clone();
        }
        let res = who
            .client()
            .post(format!(
                "{}/threads/{}/claim/release",
                self.base,
                held["id"].as_str().unwrap()
            ))
            .json(&body)
            .send()
            .await
            .unwrap();
        (res.status(), res.json().await.unwrap_or(Value::Null))
    }

    /// The same release over MCP: the JSON-RPC response.
    async fn release_mcp(&self, who: &Caller, held: &Value, extra: Value) -> Value {
        let mut args = json!({ "thread_id": held["id"], "claim_lease_id": held["claim_lease_id"] });
        for (key, value) in extra.as_object().unwrap() {
            args[key] = value.clone();
        }
        who.client()
            .post(format!("{}/mcp", self.base))
            .json(&json!({
                "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": { "name": "release_claim", "arguments": args }
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap()
    }

    async fn holder(&self, thread: ThreadId) -> Value {
        json!(self.store.get_thread(thread).await.unwrap().assignee_id)
    }
}

#[tokio::test]
async fn a_claimant_with_no_capacity_is_offered_nothing_and_its_task_moves_on_at_once() {
    for over_mcp in [false, true] {
        let r = room().await;
        let first = r.task("first").await;
        r.task("second").await;
        let held = r.next(&r.a).await;
        assert_eq!(held["id"], json!(first));

        let out = json!({ "decline": "no_capacity", "until": Utc::now() + Duration::hours(3) });
        if over_mcp {
            let done = r.release_mcp(&r.a, &held, out).await;
            assert!(done.get("error").is_none(), "{done}");
        } else {
            let (status, body) = r.release(&r.a, &held, out).await;
            assert_eq!(status, StatusCode::OK, "{body}");
            assert_eq!(body["assignee_id"], Value::Null);
        }

        assert_eq!(r.next(&r.a).await, Value::Null, "mcp {over_mcp}");
        assert_eq!(r.next(&r.b).await["id"], json!(first), "mcp {over_mcp}");
    }
}

/// Everything but a known reason and a time is refused, over both transports,
/// before the claim moves: there is no field an account or a secret fits in.
#[tokio::test]
async fn a_release_has_no_field_for_an_account_or_a_credential() {
    let r = room().await;
    let thread = r.task("first").await;
    let held = r.next(&r.a).await;
    let later = json!(Utc::now() + Duration::hours(3));
    let refused = [
        json!({ "decline": "no_capacity", "account": "me@example.com" }),
        json!({ "decline": "no_capacity", "note": "sk-test-0000 is spent" }),
        json!({ "decline": "no_capacity", "reason": "me@example.com" }),
        json!({ "decline": "me@example.com is out of quota" }),
        json!({ "decline": "no_capacity", "until": "when me@example.com resets" }),
        // A time says nothing beside another reason, or beside none.
        json!({ "decline": "unworkable", "until": later }),
        json!({ "until": later }),
        json!({ "decline": "no_capacity", "until": Utc::now() + Duration::days(40) }),
    ];
    for extra in refused {
        let (status, body) = r.release(&r.a, &held, extra.clone()).await;
        assert!(
            status == StatusCode::BAD_REQUEST || status == StatusCode::UNPROCESSABLE_ENTITY,
            "{extra} answered {status}: {body}"
        );
        let answer = r.release_mcp(&r.a, &held, extra.clone()).await;
        assert_eq!(answer["error"]["code"], json!(-32602), "{extra}: {answer}");
        assert_eq!(r.holder(thread).await, json!(r.a.member_id), "{extra}");
    }

    // What the event log keeps of a good one is the reason and the time.
    let (status, _) = r
        .release(
            &r.a,
            &held,
            json!({ "decline": "no_capacity", "until": later }),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let events: Value = r
        .tenant
        .client()
        .get(format!(
            "{}/workspaces/{}/events?limit=100",
            r.base, r.tenant.workspace_id.0
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let log = events.to_string();
    assert!(log.contains("this member has no capacity until"), "{log}");
}

/// REST takes the declines MCP already took.
#[tokio::test]
async fn rest_takes_the_declines_about_one_thread_too() {
    let r = room().await;
    let first = r.task("first").await;
    let second = r.task("second").await;
    let held = r.next(&r.a).await;
    // Not a review that names its author's family: refused, and still held.
    let (status, _) = r
        .release(&r.a, &held, json!({ "decline": "own_family" }))
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(r.holder(first).await, json!(r.a.member_id));

    let (status, body) = r
        .release(&r.a, &held, json!({ "decline": "unworkable" }))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(r.next(&r.a).await["id"], json!(second));
    assert_eq!(r.next(&r.b).await["id"], json!(first));
}
