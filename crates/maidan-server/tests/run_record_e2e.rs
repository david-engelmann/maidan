//! A transcript of what an agent did under a claim (Next 63), over REST: an
//! admin turns it on, the claim's holder sends it, and whoever may read the
//! task reads it. A refused one leaves nothing behind.

use std::sync::Arc;

use maidan_artifacts::LocalFsStore;
use maidan_bus::InMemoryBus;
use maidan_server::{
    router,
    test_support::{tenant, Caller},
    AppState,
};
use maidan_store::{prelude::*, run_sqlite_migrations};
use maidan_types::{ChannelId, MemberKind, NewChannel, NewThread, ThreadId, WorkspaceId};
use reqwest::StatusCode;
use serde_json::{json, Value};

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

    async fn status(&self, who: &Caller, path: &str) -> StatusCode {
        let sent = who.client().get(format!("{}{path}", self.base)).send();
        sent.await.unwrap().status()
    }
}

/// How many files are under `dir`: what the artifact store holds.
fn stored(dir: &std::path::Path) -> usize {
    let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
    entries
        .map(|entry| match entry.path() {
            path if path.is_dir() => stored(&path),
            _ => 1,
        })
        .sum()
}

#[tokio::test]
async fn an_agents_run_is_kept_where_it_was_asked_for_and_read_by_who_reads_the_task() {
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
    let kept_in = tempfile::tempdir().unwrap();
    let state = AppState::for_tests(
        store.clone(),
        Arc::new(LocalFsStore::new(kept_in.path())),
        Arc::new(InMemoryBus::with_capacity(64)),
        Arc::new(maidan_search::SqliteSearch::new(pool)),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let api = Api {
        base: format!("http://{}", listener.local_addr().unwrap()),
    };
    let app = router(state);
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let home = tenant(store.as_ref(), "home").await;
    let away = tenant(store.as_ref(), "away").await;
    let admin = Caller {
        member_id: home.admin_id,
        token: home.token.clone(),
    };
    let agent = home
        .member(store.as_ref(), "agent", MemberKind::Agent)
        .await;
    let person = home
        .member(store.as_ref(), "person", MemberKind::Human)
        .await;
    let stranger = away.member(store.as_ref(), "out", MemberKind::Human).await;
    let task = claimed(store.as_ref(), &api, home.workspace_id, &agent).await;

    let switch = format!("/workspaces/{}/run-records", home.workspace_id.0);
    let on = json!({ "enabled": true });
    let put = |who: &Caller, body: &Value| {
        let sent = who.client().put(format!("{}{switch}", api.base));
        let sent = sent.json(body).send();
        async move { sent.await.unwrap().status() }
    };
    assert_eq!(api.get(&agent, &switch).await, json!({ "enabled": false }));
    let run = format!("/threads/{}/claim/run-record", task.0 .0);
    let said = |text: &str| json!({ "claim_lease_id": task.1, "transcript": text });
    let (status, why) = api.post(&agent, &run, said("$ cargo test\nok")).await;
    assert_eq!(status, StatusCode::CONFLICT, "{why}");
    assert_eq!(put(&stranger, &on).await, StatusCode::FORBIDDEN);
    assert_eq!(put(&admin, &on).await, StatusCode::OK);
    assert_eq!(api.get(&agent, &switch).await, on);

    let shaped = format!("AKIA{}", "ABCD1234".repeat(2));
    let own = (&agent.token, "the token it was sent with");
    for (leak, reason) in [own, (&shaped, "an AWS access key id")] {
        let sent = said(&format!("$ env\nTOKEN={leak}"));
        let (status, why) = api.post(&agent, &run, sent).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let why = why.to_string();
        assert!(
            why.contains(reason) && !why.contains(leak.as_str()),
            "{why}"
        );
    }
    let (status, _) = api.post(&person, &run, said("not mine")).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(stored(kept_in.path()), 0, "nothing was kept so far");

    let (status, kept) = api.post(&agent, &run, said("$ cargo test\nok")).await;
    assert_eq!(status, StatusCode::CREATED, "{kept}");
    let runs_of = format!("/threads/{}/runs", task.0 .0);
    let runs = api.get(&person, &runs_of).await;
    assert_eq!(runs[0]["member_id"], json!(agent.member_id));
    assert_eq!(runs[0]["record"], kept);
    assert!(
        !runs.to_string().contains(task.1.as_str().unwrap()),
        "no lease"
    );
    let transcript = format!("/artifacts/{}", kept["sha256"].as_str().unwrap());
    let read = person.client().get(format!("{}{transcript}", api.base));
    let read = read.send().await.unwrap().text().await.unwrap();
    assert_eq!(read, "$ cargo test\nok");
    for path in [&runs_of, &transcript] {
        let status = api.status(&stranger, path).await;
        assert!(
            [StatusCode::NOT_FOUND, StatusCode::FORBIDDEN].contains(&status),
            "{path}: {status}"
        );
    }
}

/// A task `agent` holds, and its claim's token.
async fn claimed(
    store: &dyn Store,
    api: &Api,
    workspace_id: WorkspaceId,
    agent: &Caller,
) -> (ThreadId, Value) {
    let channel: ChannelId = store
        .create_channel(NewChannel {
            workspace_id,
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
            title: Some("task".into()),
            description: None,
            created_by: None,
        })
        .await
        .unwrap()
        .id;
    let claim = json!({ "lease_secs": 600 });
    let path = format!("/channels/{}/threads/claim-next", channel.0);
    let (status, held) = api.post(agent, &path, claim).await;
    assert!(status.is_success(), "{held}");
    (thread, held["claim_lease_id"].clone())
}
