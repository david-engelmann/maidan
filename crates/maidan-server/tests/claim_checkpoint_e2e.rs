//! A worker is killed part way and another one finishes its task from where it
//! stood: the first leaves a checkpoint over MCP, its lease lapses, and the
//! next claim answer, the thread read and the context pack all hand the second
//! the branch and the commit, marked as the first one's words. The first
//! cannot write another, a list read stays light, and a branch name that a
//! shell would read as more than a name is refused on both surfaces.

use std::sync::Arc;

use maidan_artifacts::LocalFsStore;
use maidan_bus::InMemoryBus;
use maidan_server::{
    router,
    test_support::{tenant, Caller},
    AppState,
};
use maidan_store::{prelude::*, run_sqlite_migrations};
use maidan_types::{MemberKind, NewChannel, NewThread, CHECKPOINT_PROVENANCE};
use reqwest::StatusCode;
use serde_json::{json, Value};

const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";

struct Api {
    base: String,
}

impl Api {
    async fn post(&self, who: &Caller, path: &str, body: Value) -> (StatusCode, Value) {
        let res = who
            .client()
            .post(format!("{}{path}", self.base))
            .json(&body)
            .send()
            .await
            .unwrap();
        let status = res.status();
        (status, res.json().await.unwrap_or(Value::Null))
    }

    async fn get(&self, who: &Caller, path: &str) -> Value {
        let res = who
            .client()
            .get(format!("{}{path}", self.base))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK, "{path}");
        res.json().await.unwrap()
    }

    /// One MCP tool call: what it returned, or its JSON-RPC error.
    async fn tool(&self, who: &Caller, name: &str, arguments: Value) -> Result<Value, Value> {
        let call = json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": { "name": name, "arguments": arguments }
        });
        let answer = self.post(who, "/mcp", call).await.1;
        match answer["result"]["content"][0]["text"].as_str() {
            Some(text) if answer["result"]["isError"] != json!(true) => {
                Ok(serde_json::from_str(text).unwrap())
            }
            _ => Err(answer),
        }
    }
}

#[tokio::test]
async fn the_next_worker_continues_from_the_checkpoint_of_one_that_was_killed() {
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
    let api = Api {
        base: format!("http://{}", listener.local_addr().unwrap()),
    };
    let app = router(state);
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let home = tenant(store.as_ref(), "home").await;
    let killed = home
        .member(store.as_ref(), "killed", MemberKind::Agent)
        .await;
    let finisher = home
        .member(store.as_ref(), "finisher", MemberKind::Agent)
        .await;
    let channel = store
        .create_channel(NewChannel {
            workspace_id: home.workspace_id,
            name: "queue".into(),
            topic: None,
            private: false,
        })
        .await
        .unwrap()
        .id;
    let thread = store
        .create_thread(NewThread {
            channel_id: channel,
            parent_thread_id: None,
            title: Some("write the parser".into()),
            description: None,
            created_by: None,
        })
        .await
        .unwrap()
        .id;

    let claim = json!({ "channel_id": channel, "lease_secs": 600 });
    let first = api
        .tool(&killed, "claim_next_thread", claim.clone())
        .await
        .unwrap();
    assert_eq!(first["id"], json!(thread));
    assert!(
        first.get("checkpoint").is_none(),
        "nobody left one: {first}"
    );
    let lease = first["claim_lease_id"].clone();
    let left = json!({
        "done": "the lexer, with its tests",
        "remaining": "the parser",
        "next_step": "write parse_expr",
        "branch": "feat/parser",
        "head_sha": HEAD,
    });
    let with = |fields: &Value, over: Value| {
        let mut body = fields.clone();
        for (key, value) in over.as_object().unwrap() {
            body[key] = value.clone();
        }
        body
    };
    let written = api
        .tool(
            &killed,
            "checkpoint_claim",
            with(
                &left,
                json!({ "thread_id": thread, "claim_lease_id": lease }),
            ),
        )
        .await
        .unwrap();
    assert_eq!(written["current_claim"], json!(true));
    assert!(
        !written.to_string().contains(lease.as_str().unwrap()),
        "the fencing token is not part of the note: {written}"
    );

    // The worker is killed: nothing renews its lease, and no reaper comes by.
    sqlx::query("UPDATE maidan_threads SET assignment_expires_at = ? WHERE id = ?")
        .bind((chrono::Utc::now() - chrono::Duration::minutes(1)).to_rfc3339())
        .bind(thread.0)
        .execute(&pool)
        .await
        .unwrap();
    let path = format!("/threads/{}/claim/checkpoint", thread.0);
    let late = json!({ "claim_lease_id": lease, "next_step": "too late" });
    let (status, refused) = api.post(&killed, &path, late.clone()).await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert!(
        refused["type"].as_str().unwrap().ends_with("claim-lost"),
        "{refused}"
    );

    let next = format!("/channels/{}/threads/claim-next", channel.0);
    let (status, second) = api
        .post(&finisher, &next, json!({ "lease_secs": 600 }))
        .await;
    assert_eq!(status, StatusCode::OK, "{second}");
    let found = &second["checkpoint"];
    for (field, words) in left.as_object().unwrap() {
        assert_eq!(&found[field], words, "{field}: {found}");
    }
    assert_eq!(found["written_by"], json!(killed.member_id));
    assert_eq!(found["current_claim"], json!(false));
    assert_eq!(found["provenance"], json!(CHECKPOINT_PROVENANCE));

    let detail = api.get(&finisher, &format!("/threads/{}", thread.0)).await;
    assert_eq!(&detail["checkpoint"], found, "the thread read");
    let pack = api
        .get(&finisher, &format!("/threads/{}/context", thread.0))
        .await;
    assert_eq!(&pack["checkpoint"], found, "the context pack");
    let page = api
        .get(&finisher, &format!("/channels/{}/threads", channel.0))
        .await;
    assert!(!page.to_string().contains("parse_expr"), "a list: {page}");

    // Its writer is out: it cannot speak for the task any more.
    let mut stale = late;
    stale["thread_id"] = json!(thread);
    let refused = api
        .tool(&killed, "checkpoint_claim", stale)
        .await
        .unwrap_err();
    assert_eq!(refused["error"]["code"], json!(-32012), "{refused}");

    // The new holder's own replaces it, once it says something fit to pass on.
    let lease = second["claim_lease_id"].clone();
    for bad in [
        json!({}),
        json!({ "next_step": "  " }),
        json!({ "branch": "--upload-pack=touch x" }),
        json!({ "branch": "$(id)" }),
        json!({ "head_sha": "abc123" }),
        json!({ "done": "x".repeat(1001) }),
    ] {
        let body = with(&bad, json!({ "claim_lease_id": lease }));
        let (status, answer) = api.post(&finisher, &path, body.clone()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}: {answer}");
        let refused = api
            .tool(
                &finisher,
                "checkpoint_claim",
                with(&body, json!({ "thread_id": thread })),
            )
            .await
            .unwrap_err();
        assert_eq!(refused["error"]["code"], json!(-32602), "{bad}: {refused}");
    }
    let own = json!({ "claim_lease_id": lease, "next_step": "open the pull request" });
    let (status, own) = api.post(&finisher, &path, own).await;
    assert_eq!(status, StatusCode::OK, "{own}");
    let (status, named) = api
        .post(
            &finisher,
            &format!("/threads/{}/assignee/claim", thread.0),
            json!({}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{named}");
    let seen = &named["thread"]["checkpoint"];
    assert_eq!(seen["next_step"], json!("open the pull request"));
    assert!(seen.get("branch").is_none(), "replaced whole: {seen}");
}
