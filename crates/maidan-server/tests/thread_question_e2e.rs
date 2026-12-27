//! An agent asks a person a question they can answer with one click (Next 60):
//! it reaches the task's owner with its options, only a person answers it, the
//! answer is a message on the task, and whoever holds the task then reads it
//! and says so. A plain reply answers it too. Neither an agent, nor a delegate
//! of the person, nor another tenant can answer.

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

struct World {
    api: Api,
    store: Arc<dyn Store>,
    workspace: WorkspaceId,
    channel: ChannelId,
    admin: Caller,
    agent: Caller,
    person: Caller,
    stranger: Caller,
}

impl World {
    async fn new() -> Self {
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
        let agent = home
            .member(store.as_ref(), "agent", MemberKind::Agent)
            .await;
        let person = home
            .member(store.as_ref(), "person", MemberKind::Human)
            .await;
        let stranger = away.member(store.as_ref(), "out", MemberKind::Human).await;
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
        Self {
            api,
            store,
            workspace: home.workspace_id,
            channel,
            admin: Caller {
                member_id: home.admin_id,
                token: home.token.clone(),
            },
            agent,
            person,
            stranger,
        }
    }

    /// A task of the person's that the agent has claimed.
    async fn task(&self, title: &str) -> (ThreadId, Value) {
        let thread = self
            .store
            .create_thread(NewThread {
                channel_id: self.channel,
                parent_thread_id: None,
                title: Some(title.into()),
                description: None,
                created_by: None,
            })
            .await
            .unwrap()
            .id;
        self.store
            .set_thread_owner(thread, Some(self.person.member_id))
            .await
            .unwrap();
        let claimed = self.claim(&self.agent).await;
        assert_eq!(claimed["id"], json!(thread));
        (thread, claimed)
    }

    async fn claim(&self, who: &Caller) -> Value {
        let claim = json!({ "channel_id": self.channel, "lease_secs": 600 });
        self.api
            .tool(who, "claim_next_thread", claim)
            .await
            .unwrap()
    }

    async fn ask(&self, thread: ThreadId) -> Value {
        let declared = self
            .api
            .tool(&self.agent, "declare_status", asking(thread, question()))
            .await
            .unwrap();
        assert_eq!(declared["status"], json!("needs_input"));
        declared["question"].clone()
    }

    async fn waiting(&self) -> Vec<Value> {
        let path = format!("/members/{}/waiting", self.person.member_id.0);
        let inbox = self.api.get(&self.person, &path).await;
        let items = inbox["items"].as_array().unwrap().iter();
        items
            .filter(|i| i["kind"] == json!("question"))
            .cloned()
            .map(|mut item| {
                // It ages between two reads.
                item.as_object_mut().unwrap().remove("age_secs");
                item
            })
            .collect()
    }

    async fn read(&self, thread: ThreadId) -> Value {
        self.api
            .get(&self.agent, &format!("/threads/{}", thread.0))
            .await["question"]
            .clone()
    }

    /// The person's authority, borrowed by the agent.
    async fn borrowed(&self) -> reqwest::Client {
        let grant = json!({
            "subject_id": self.person.member_id,
            "delegate_id": self.agent.member_id,
            "capabilities": ["workspace:read", "message:post"],
            "purpose": "post for the person",
            "expires_at": chrono::Utc::now() + chrono::Duration::hours(1),
        });
        let path = format!("/workspaces/{}/delegation-grants", self.workspace.0);
        let (status, grant) = self.api.post(&self.admin, &path, grant).await;
        assert!(status.is_success(), "{grant}");
        let exchange = json!({ "grant_id": grant["id"] });
        let (status, token) = self
            .api
            .post(&self.agent, "/tokens/delegate", exchange)
            .await;
        assert!(status.is_success(), "{token}");
        maidan_server::test_support::bearer_client(token["token"]["secret"].as_str().unwrap())
    }
}

fn question() -> Value {
    json!({
        "why_now": "the migration runs next",
        "options": [
            { "label": "Keep v1", "detail": "nothing changes for a month" },
            { "label": "Move to v2" }
        ],
        "links": ["https://example.com/plan"],
        "draft": { "to": "ops@example.com", "text": "We move tonight." }
    })
}

fn asking(thread: ThreadId, question: Value) -> Value {
    json!({
        "thread_id": thread, "status": "needs_input", "note": "Which schema?",
        "question": question
    })
}

fn answer_path(thread: ThreadId) -> String {
    format!("/threads/{}/question/answer", thread.0)
}

#[tokio::test]
async fn one_click_answers_an_agent_and_whoever_holds_the_task_confirms_it() {
    let w = World::new().await;
    let (thread, claimed) = w.task("migrate").await;
    assert!(claimed.get("question").is_none(), "nobody asked: {claimed}");
    let asked = w.ask(thread).await;
    assert_eq!(asked["question"], json!("Which schema?"));
    for (field, sent) in question().as_object().unwrap() {
        assert_eq!(&asked[field], sent, "{field}");
    }
    assert!(asked.get("answer").is_none(), "{asked}");

    let waiting = w.waiting().await;
    assert_eq!(waiting.len(), 1, "once, not also as a status: {waiting:?}");
    assert_eq!(waiting[0]["detail"], json!("Which schema?"));
    assert_eq!(waiting[0]["question"], asked);

    // The task goes back to the queue with nobody's answer picked.
    let release = json!({ "claim_lease_id": claimed["claim_lease_id"] });
    let path = format!("/threads/{}/claim/release", thread.0);
    let (status, body) = w.api.post(&w.agent, &path, release).await;
    assert!(status.is_success(), "{body}");
    assert_eq!(w.waiting().await, waiting, "still asked, and since when");

    let click = json!({ "question_id": asked["id"], "option": 1 });
    let path = answer_path(thread);
    let (status, _) = w.api.post(&w.agent, &path, click.clone()).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "an agent answered");
    let (status, _) = w.api.post(&w.stranger, &path, click.clone()).await;
    assert!(
        matches!(status, StatusCode::FORBIDDEN | StatusCode::NOT_FOUND),
        "another tenant: {status}"
    );
    let borrowed = w.borrowed().await;
    let res = borrowed
        .post(format!("{}{path}", w.api.base))
        .json(&click)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::FORBIDDEN, "a delegate answered");
    for bad in [json!({ "option": 2 }), json!({}), json!({ "text": " " })] {
        let mut bad = bad;
        bad["question_id"] = asked["id"].clone();
        let (status, body) = w.api.post(&w.person, &path, bad).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    }
    assert_eq!(w.read(thread).await, asked, "nothing above answered it");

    let (status, answered) = w.api.post(&w.person, &path, click.clone()).await;
    assert_eq!(status, StatusCode::OK, "{answered}");
    assert_eq!(answered["answer"]["option"], json!(1));
    assert_eq!(answered["answer"]["label"], json!("Move to v2"));
    assert_eq!(answered["answer"]["answered_by"], json!(w.person.member_id));
    assert!(w.waiting().await.is_empty(), "it waits on nobody");
    let (status, _) = w.api.post(&w.person, &path, click).await;
    assert_eq!(status, StatusCode::CONFLICT, "answered once");
    let messages = w.store.list_messages(thread, 10).await.unwrap();
    assert_eq!(messages.len(), 1, "one answer, one message");
    assert_eq!(messages[0].body, "Move to v2");
    assert_eq!(messages[0].author_id, w.person.member_id);

    // Whoever takes the task next has the question and the answer.
    let next = w.claim(&w.admin).await;
    assert_eq!(next["question"], answered, "the claim answer");
    let pack = w
        .api
        .get(&w.agent, &format!("/threads/{}/context", thread.0))
        .await;
    assert_eq!(pack["question"], answered, "the context pack");
    let listed = w
        .api
        .get(&w.agent, &format!("/channels/{}/threads", w.channel.0))
        .await;
    assert!(
        listed.as_array().unwrap()[0].get("question").is_none(),
        "a list read stays light"
    );
    let confirm = json!({
        "thread_id": thread, "status": "working", "note": "Moving to v2.",
        "answer_received": asked["id"]
    });
    let declared = w
        .api
        .tool(&w.admin, "declare_status", confirm)
        .await
        .unwrap();
    assert!(declared["question"]["answer"]["received_at"].is_string());
    assert_eq!(w.read(thread).await, declared["question"]);
}

#[tokio::test]
async fn a_persons_reply_answers_in_their_own_words_and_a_delegates_does_not() {
    let w = World::new().await;
    let (thread, _) = w.task("migrate").await;
    let asked = w.ask(thread).await;
    let path = format!("/threads/{}/messages", thread.0);
    let sent = w
        .borrowed()
        .await
        .post(format!("{}{path}", w.api.base))
        .json(&json!({ "body": "Keep v1" }))
        .send()
        .await
        .unwrap();
    assert_eq!(sent.status(), StatusCode::CREATED);
    assert_eq!(
        w.read(thread).await,
        asked,
        "a delegate spoke, not a person"
    );

    let words = json!({ "body": "neither, ask Sam" });
    let (status, message) = w.api.post(&w.person, &path, words).await;
    assert_eq!(status, StatusCode::CREATED);
    let answer = w.read(thread).await["answer"].clone();
    assert_eq!(answer["message_id"], message["id"]);
    assert!(answer.get("option").is_none(), "none was picked: {answer}");
    assert!(w.waiting().await.is_empty());

    // The same over MCP.
    w.ask(thread).await;
    let words = json!({ "thread_id": thread, "body": "still neither" });
    w.api.tool(&w.person, "post_message", words).await.unwrap();
    assert!(w.read(thread).await["answer"]["message_id"].is_string());
}

#[tokio::test]
async fn a_question_without_a_choice_is_refused_on_both_surfaces() {
    let w = World::new().await;
    let (thread, _) = w.task("migrate").await;
    let mut one = question();
    one["options"].as_array_mut().unwrap().truncate(1);
    let mut unknown = question();
    unknown["default"] = json!(0);
    let mut working = asking(thread, question());
    working["status"] = json!("working");
    for bad in [asking(thread, one), asking(thread, unknown), working] {
        let refused = w.api.tool(&w.agent, "declare_status", bad.clone()).await;
        assert!(refused.is_err(), "{bad} over MCP: {refused:?}");
        let mut body = bad.clone();
        body.as_object_mut().unwrap().remove("thread_id");
        let res = w
            .agent
            .client()
            .put(format!("{}/threads/{}/status", w.api.base, thread.0))
            .json(&body)
            .send()
            .await
            .unwrap();
        assert!(res.status().is_client_error(), "{bad} over REST");
    }
    assert_eq!(w.read(thread).await, Value::Null);
    assert!(w.waiting().await.is_empty());
}
