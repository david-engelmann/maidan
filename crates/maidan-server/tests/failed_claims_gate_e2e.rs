//! A task whose claims keep failing, seen from outside: five releases with
//! nothing to show and it is offered to nobody, one tick of the reaper opens
//! one approval gate and says so on the bus, a worker can neither wave it
//! through nor turn it down, over REST or MCP, another workspace cannot see
//! it, and the person who last held the task may put it back.

use std::{collections::HashSet, sync::Arc, time::Duration};

use futures::StreamExt;
use maidan_artifacts::LocalFsStore;
use maidan_bus::{BusItem, EventBus, InMemoryBus};
use maidan_server::{
    claim_reaper::ask_about_failed_claims_once,
    router,
    test_support::{tenant, token, Caller},
    AppState,
};
use maidan_store::{prelude::*, run_sqlite_migrations};
use maidan_types::{
    EventFilter, EventKind, MemberId, MemberKind, NewChannel, NewMaidanSession, NewThread,
    WorkspaceId,
};
use reqwest::StatusCode;
use serde_json::{json, Value};

const SESSION_SECRET: &[u8] = b"failed-claims-gate-session-secret!";
const REFUSAL: &str = "only a person or channel admin can decide a failed-claims gate";

async fn signed_in(store: &dyn Store, ws: WorkspaceId, member: MemberId) -> String {
    let session = store
        .create_session(NewMaidanSession {
            workspace_id: ws,
            member_id: member,
            api_token_id: None,
            oidc_identity_id: None,
            expires_at: chrono::Utc::now() + chrono::Duration::hours(1),
        })
        .await
        .unwrap();
    let mut headers = axum::http::HeaderMap::new();
    maidan_server::session::set_session_cookie(
        &mut headers,
        session.id,
        3600,
        false,
        SESSION_SECRET,
    )
    .unwrap();
    let cookie = headers[axum::http::header::SET_COOKIE].to_str().unwrap();
    cookie.split(';').next().unwrap().to_string()
}

/// What a worker's token holds: it can work a task and post, and decide
/// nothing.
fn work() -> Vec<String> {
    use maidan_auth::capability::{
        MESSAGE_POST, THREAD_TRANSITION, WORKSPACE_READ, WORKSPACE_WRITE,
    };
    [
        WORKSPACE_READ,
        WORKSPACE_WRITE,
        THREAD_TRANSITION,
        MESSAGE_POST,
    ]
    .map(String::from)
    .to_vec()
}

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

    async fn gates(&self, who: &Caller, ws: WorkspaceId) -> (StatusCode, Value) {
        let res = who
            .client()
            .get(format!("{}/workspaces/{}/approval-gates", self.base, ws.0))
            .send()
            .await
            .unwrap();
        let status = res.status();
        (status, res.json().await.unwrap_or(Value::Null))
    }

    /// `approval_decide` over MCP; the whole answer as text.
    async fn decide(&self, who: &Caller, gate: &str, decision: &str) -> String {
        let call = json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {
                "name": "approval_decide",
                "arguments": { "gate_id": gate, "decision": decision }
            }
        });
        self.post(who, "/mcp", call).await.1.to_string()
    }
}

#[tokio::test]
async fn a_task_that_keeps_failing_waits_for_a_person_and_a_worker_cannot_decide() {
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
    let bus = Arc::new(InMemoryBus::with_capacity(64));
    let mut state = AppState::for_tests(
        store.clone(),
        Arc::new(LocalFsStore::new(tempfile::tempdir().unwrap().path())),
        bus.clone(),
        Arc::new(maidan_search::SqliteSearch::new(pool)),
    );
    state.sessions = Some(maidan_server::session::SessionSettings {
        secret: Arc::from(SESSION_SECRET),
        ttl_secs: 3600,
        cookie_secure: false,
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let api = Api {
        base: format!("http://{}", listener.local_addr().unwrap()),
    };
    let app = router(state.clone());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let home = tenant(store.as_ref(), "home").await;
    let ws = home.workspace_id;
    let mut worker = home
        .member(store.as_ref(), "worker", MemberKind::Agent)
        .await;
    worker.token = token(store.as_ref(), ws, worker.member_id, work()).await;
    let person = home
        .member(store.as_ref(), "person", MemberKind::Human)
        .await;
    let away = tenant(store.as_ref(), "away").await;
    // Holding every capability, but in its own workspace.
    let outsider = away
        .member(store.as_ref(), "outsider", MemberKind::Agent)
        .await;
    let channel = store
        .create_channel(NewChannel {
            workspace_id: ws,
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
            title: Some("nobody can finish this".into()),
            description: None,
            created_by: None,
        })
        .await
        .unwrap()
        .id;
    let mut asked = bus
        .subscribe(EventFilter {
            workspace_id: Some(ws),
            kinds: Some(HashSet::from([EventKind::ApprovalRequested])),
            ..EventFilter::default()
        })
        .await
        .unwrap();

    // The person holds it last, so the gate is put down to them.
    for who in [&worker, &worker, &worker, &worker, &person] {
        assert_eq!(ask_about_failed_claims_once(&state).await, 0);
        let (status, claim) = api
            .post(
                who,
                &format!("/threads/{}/assignee/claim", thread.0),
                json!({}),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{claim}");
        let lease = claim["thread"]["claim_lease_id"].clone();
        let (status, body) = api
            .post(
                who,
                &format!("/threads/{}/claim/release", thread.0),
                json!({ "claim_lease_id": lease }),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }
    let next = format!("/channels/{}/threads/claim-next", channel.0);
    let (status, offered) = api.post(&worker, &next, json!({ "lease_secs": 60 })).await;
    assert_eq!((status, offered), (StatusCode::OK, Value::Null));

    assert_eq!(ask_about_failed_claims_once(&state).await, 1);
    assert_eq!(ask_about_failed_claims_once(&state).await, 0, "asked once");
    let event = tokio::time::timeout(Duration::from_secs(5), asked.next())
        .await
        .expect("published")
        .expect("open stream");
    let BusItem::Event(event) = event else {
        panic!("a lagged stream: {event:?}");
    };
    assert_eq!(event.event.thread_id(), Some(thread));

    let (status, list) = api.gates(&worker, ws).await;
    assert_eq!(status, StatusCode::OK, "{list}");
    let view = &list[0];
    assert_eq!(view["gate"]["kind"], "failed_claims", "{list}");
    assert_eq!(view["gate"]["requested_by"], json!(person.member_id));
    let gate = view["gate"]["id"].as_str().unwrap();
    let answer = format!("/approval-gates/{gate}/answer");
    for action in ["accept", "decline", "cancel"] {
        let body = json!({ "request_state": view["request_state"], "action": action });
        let (status, said) = api.post(&worker, &answer, body.clone()).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{action}: {said}");
        assert_eq!(said["detail"], REFUSAL, "{action}");
        let (status, _) = api.post(&outsider, &answer, body).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{action} from outside");
    }
    for decision in ["accept", "decline"] {
        let said = api.decide(&worker, gate, decision).await;
        assert!(said.contains(REFUSAL), "{decision}: {said}");
        let said = api.decide(&outsider, gate, decision).await;
        assert!(said.contains("no such approval gate"), "{decision}: {said}");
    }
    assert_eq!(
        api.gates(&outsider, ws).await.0,
        StatusCode::FORBIDDEN,
        "another workspace's gates are not listed"
    );

    // The person asked for nothing, so accepting is not granting their own
    // request.
    let accepted = reqwest::Client::new()
        .post(format!("{}/ui/api{answer}", api.base))
        .header(
            reqwest::header::COOKIE,
            signed_in(store.as_ref(), ws, person.member_id).await,
        )
        .header("sec-fetch-site", "same-origin")
        .header(reqwest::header::ORIGIN, &api.base)
        .json(&json!({ "request_state": view["request_state"], "action": "accept" }))
        .send()
        .await
        .unwrap();
    assert_eq!(accepted.status(), StatusCode::OK);
    let (_, offered) = api
        .post(&outsider, &next, json!({ "lease_secs": 60 }))
        .await;
    assert_ne!(
        offered["id"],
        json!(thread),
        "still not another workspace's"
    );
    let (status, offered) = api
        .post(
            &home_seat(&home, store.as_ref()).await,
            &next,
            json!({ "lease_secs": 60 }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{offered}");
    assert_eq!(offered["id"], json!(thread), "offered again");
}

/// A fresh seat, which no earlier release holds back from the task.
async fn home_seat(home: &maidan_server::test_support::Tenant, store: &dyn Store) -> Caller {
    home.member(store, "fresh", MemberKind::Agent).await
}
