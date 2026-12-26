//! A person answers an agent's question from Slack (Next 61). They link the
//! Slack account themselves and its holder confirms; the question reaches it
//! with a button for each option, and a press is recorded as their answer.
//! Nobody else's press counts, and what would send something out is answered
//! in the console.

use std::sync::{Arc, Mutex};

use maidan_artifacts::LocalFsStore;
use maidan_bus::InMemoryBus;
use maidan_server::{
    egress_worker, notification_router, router,
    slack::{slack_signature, SlackError, SlackSender},
    test_support::{connect, tenant, Caller, MockConnections},
    AppState, FederationRuntime,
};
use maidan_store::{prelude::*, run_sqlite_migrations};
use maidan_types::{
    ChannelMemberRole, ConnectionSurface, DeclaredStatus, ExternalRef, MemberKind, MessageOrigin,
    NewChannel, NewThread, QuestionAsk, QuestionStep, ThreadId, ThreadQuestion, WorkspaceId,
};
use reqwest::StatusCode;
use serde_json::{json, Value};

const TEAM: &str = "T0HOME";
const ADA: &str = "U0ADA00";
const EVE: &str = "U0EVE00";

/// What one workspace's Slack was told.
#[derive(Default)]
struct Slack {
    /// To whom, and the blocks.
    posted: Mutex<Vec<(String, Value)>>,
    /// Which message, and what it became.
    updated: Mutex<Vec<(String, String)>>,
}

#[async_trait::async_trait]
impl SlackSender for Slack {
    async fn post_message(
        &self,
        _: &str,
        _: &str,
        _: Option<&str>,
    ) -> Result<Option<ExternalRef>, SlackError> {
        unreachable!("a question and a confirmation have buttons")
    }

    async fn post_blocks(
        &self,
        channel: &str,
        _: &str,
        blocks: &Value,
    ) -> Result<Option<ExternalRef>, SlackError> {
        self.posted
            .lock()
            .unwrap()
            .push((channel.into(), blocks.clone()));
        Ok(None)
    }

    async fn update_message(&self, _: &str, ts: &str, text: &str) -> Result<(), SlackError> {
        self.updated.lock().unwrap().push((ts.into(), text.into()));
        Ok(())
    }
}

impl Slack {
    /// The buttons of the last message: label and value.
    fn buttons(&self) -> Vec<(String, String)> {
        let posted = self.posted.lock().unwrap();
        let (_, blocks) = posted.last().expect("a message");
        blocks
            .as_array()
            .unwrap()
            .iter()
            .filter(|b| b["type"] == json!("actions"))
            .flat_map(|b| b["elements"].as_array().unwrap())
            .map(|e| {
                let of = |v: &Value| v.as_str().unwrap().to_owned();
                (of(&e["text"]["text"]), of(&e["value"]))
            })
            .collect()
    }

    fn sent(&self) -> usize {
        self.posted.lock().unwrap().len()
    }

    /// What message `ts` became, once the server got to it.
    async fn became(&self, ts: &str) -> String {
        for _ in 0..200 {
            let found = self
                .updated
                .lock()
                .unwrap()
                .iter()
                .rfind(|(at, _)| at == ts)
                .map(|(_, text)| text.clone());
            if let Some(text) = found {
                return text;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        panic!("message {ts} was never updated")
    }
}

struct World {
    state: AppState,
    store: Arc<dyn Store>,
    base: String,
    home: WorkspaceId,
    away: WorkspaceId,
    slack: Arc<Slack>,
    away_slack: Arc<Slack>,
    agent: Caller,
    person: Caller,
    other: Caller,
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
        let mut state = AppState::for_tests(
            store.clone(),
            Arc::new(LocalFsStore::new(tempfile::tempdir().unwrap().path())),
            Arc::new(InMemoryBus::with_capacity(64)),
            Arc::new(maidan_search::SqliteSearch::new(pool)),
        );
        state.federation = FederationRuntime::new(true, Some(Arc::new([9u8; 32])));
        state.console_origin = Some("https://maidan.example".into());
        let (slack, away_slack) = (Arc::new(Slack::default()), Arc::new(Slack::default()));
        let factory = MockConnections::default();
        factory.slack_for("home-token", slack.clone());
        factory.slack_for("away-token", away_slack.clone());
        state.attach_connection_factory(Arc::new(factory));

        let home = tenant(store.as_ref(), "home").await;
        let away = tenant(store.as_ref(), "away").await;
        for (room, name) in [(&home, "home"), (&away, "away")] {
            connect(
                &state,
                room.workspace_id,
                room.admin_id,
                ConnectionSurface::Slack,
                &format!("{name}-token"),
                Some(&format!("{name}-secret")),
            )
            .await;
        }
        let agent = home
            .member(store.as_ref(), "agent", MemberKind::Agent)
            .await;
        let person = home.member(store.as_ref(), "ada", MemberKind::Human).await;
        let other = home.member(store.as_ref(), "eve", MemberKind::Human).await;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let app = router(state.clone());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self {
            state,
            store,
            base,
            home: home.workspace_id,
            away: away.workspace_id,
            slack,
            away_slack,
            agent,
            person,
            other,
        }
    }

    fn link_url(&self, who: &Caller) -> String {
        format!("{}/members/{}/slack-account", self.base, who.member_id.0)
    }

    async fn ask_to_link(&self, by: &Caller, of: &Caller, slack: &str) -> StatusCode {
        by.client()
            .put(self.link_url(of))
            .json(&json!({ "slack_user_id": slack }))
            .send()
            .await
            .unwrap()
            .status()
    }

    async fn confirmed(&self, who: &Caller) -> Option<bool> {
        let res = who.client().get(self.link_url(who)).send().await.unwrap();
        (res.status() == StatusCode::OK)
            .then_some(res)?
            .json::<Value>()
            .await
            .unwrap()
            .get("confirmed_at")
            .map(Value::is_string)
            .or(Some(false))
    }

    /// `user` presses the button `value` on message `ts`, as Slack tells the
    /// workspace named `on`, whose app signs it.
    async fn press(&self, on: &str, user: &str, value: &str, ts: &str) -> StatusCode {
        let secret = format!("{on}-secret");
        self.press_signed(on, &secret, user, TEAM, value, ts).await
    }

    async fn press_signed(
        &self,
        on: &str,
        secret: &str,
        user: &str,
        user_team: &str,
        value: &str,
        ts: &str,
    ) -> StatusCode {
        let payload = json!({
            "type": "block_actions",
            "team": { "id": TEAM },
            "user": { "id": user, "team_id": user_team },
            "container": { "type": "message", "channel_id": "D1", "message_ts": ts },
            "actions": [{ "type": "button", "action_id": value, "value": value }],
        });
        let body = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("payload", &payload.to_string())
            .finish();
        let workspace = if on == "home" { self.home } else { self.away };
        let at = chrono::Utc::now().timestamp().to_string();
        reqwest::Client::new()
            .post(format!(
                "{}/workspaces/{}/connections/slack/interactive",
                self.base, workspace.0
            ))
            .header("x-slack-request-timestamp", &at)
            .header("x-slack-signature", slack_signature(secret, &at, &body))
            .header("content-type", "application/x-www-form-urlencoded")
            .body(body)
            .send()
            .await
            .unwrap()
            .status()
    }

    async fn link(&self, who: &Caller, slack: &str) {
        assert_eq!(
            self.ask_to_link(who, who, slack).await,
            StatusCode::ACCEPTED
        );
        let [(_, yes)] = &self.slack.buttons()[..] else {
            panic!("one button")
        };
        assert_eq!(self.press("home", slack, yes, "link").await, StatusCode::OK);
        assert_eq!(self.confirmed(who).await, Some(true));
    }

    /// A task of the person's, on which the agent asks.
    async fn asks(&self, private: bool, draft: Value) -> (ThreadId, ThreadQuestion) {
        // Two open tasks that ask for the same thing are one.
        let name = format!("migrate-{}", uuid::Uuid::now_v7().simple());
        let channel = self
            .store
            .create_channel(NewChannel {
                workspace_id: self.home,
                name: name.clone(),
                topic: None,
                private,
            })
            .await
            .unwrap()
            .id;
        for member in [&self.agent, &self.person] {
            self.store
                .add_channel_member(channel, member.member_id, ChannelMemberRole::Member)
                .await
                .unwrap();
        }
        let thread = self
            .store
            .create_thread(NewThread {
                channel_id: channel,
                parent_thread_id: None,
                title: Some(name),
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
        self.store
            .claim_thread(thread, self.agent.member_id)
            .await
            .unwrap();
        let ask: QuestionAsk = serde_json::from_value(json!({
            "why_now": "the migration runs next",
            "options": [{ "label": "Keep v1" }, { "label": "Move to v2", "detail": "tonight" }],
            "draft": draft,
        }))
        .unwrap();
        let (_, stored) = self
            .store
            .declare_thread_status_with(
                thread,
                DeclaredStatus::NeedsInput,
                "Which <!channel> schema?".into(),
                self.agent.member_id,
                Some(QuestionStep::Ask(ask)),
            )
            .await
            .unwrap();
        // Twice, as two replicas would.
        let event = stored.opened_event().unwrap();
        for _ in 0..2 {
            notification_router::route_event(&self.state, stored.id, &event)
                .await
                .unwrap();
        }
        (thread, self.question(thread).await)
    }

    async fn question(&self, thread: ThreadId) -> ThreadQuestion {
        self.store
            .get_thread_question(thread)
            .await
            .unwrap()
            .expect("asked")
    }
}

#[tokio::test]
async fn a_person_answers_from_the_slack_account_they_confirmed() {
    let w = World::new().await;

    // Before anybody confirmed, nothing is sent there.
    assert_eq!(
        w.ask_to_link(&w.person, &w.person, ADA).await,
        StatusCode::ACCEPTED
    );
    let yes = w.slack.buttons()[0].1.clone();
    w.asks(false, Value::Null).await;
    egress_worker::sweep_once(&w.state).await;
    assert_eq!(w.slack.sent(), 1, "only the confirmation");
    // Another Slack account cannot say yes for this one.
    assert_eq!(w.press("home", EVE, &yes, "1").await, StatusCode::OK);
    assert_eq!(w.confirmed(&w.person).await, Some(false));
    assert_eq!(w.press("home", ADA, &yes, "1").await, StatusCode::OK);
    assert_eq!(w.confirmed(&w.person).await, Some(true));
    assert!(w.slack.became("1").await.contains("now answers for"));

    let (thread, _) = w.asks(false, Value::Null).await;
    egress_worker::sweep_once(&w.state).await;
    egress_worker::sweep_once(&w.state).await;
    assert_eq!(w.slack.sent(), 2, "one message for one question");
    assert_eq!(w.slack.posted.lock().unwrap()[1].0, ADA);
    let buttons = w.slack.buttons();
    let labels: Vec<&str> = buttons.iter().map(|(label, _)| label.as_str()).collect();
    assert_eq!(labels, ["Keep v1", "Move to v2", "Open in Maidan"]);

    let second = &buttons[1].1;
    assert_eq!(w.press("home", ADA, second, "2").await, StatusCode::OK);
    let answer = w.question(thread).await.answer.expect("answered");
    assert_eq!(answer.label.as_deref(), Some("Move to v2"));
    assert_eq!(answer.answered_by, Some(w.person.member_id));
    let message = w
        .store
        .get_message(answer.message_id.unwrap())
        .await
        .unwrap();
    assert_eq!(message.author_id, w.person.member_id);
    assert_eq!(
        message.provenance.map(|p| p.origin),
        Some(MessageOrigin::Slack),
        "a reader can tell it came through Slack"
    );
    let said = w.slack.became("2").await;
    assert!(said.contains("You answered: Move to v2"), "{said}");
    assert!(!said.contains("<!channel>"), "{said}");

    // A second press changes nothing and says so.
    assert_eq!(
        w.press("home", ADA, &buttons[0].1, "3").await,
        StatusCode::OK
    );
    let said = w.slack.became("3").await;
    assert!(said.contains("already answered"), "{said}");
    let still = w.question(thread).await.answer.unwrap();
    assert_eq!(still.label.as_deref(), Some("Move to v2"));
}

#[tokio::test]
async fn a_press_counts_only_for_whom_the_account_was_confirmed() {
    let w = World::new().await;
    w.link(&w.person, ADA).await;
    let (thread, _) = w.asks(false, Value::Null).await;
    egress_worker::sweep_once(&w.state).await;
    let keep = w.slack.buttons()[0].1.clone();
    let open = |w: &World| {
        let store = w.store.clone();
        async move {
            let q = store.get_thread_question(thread).await.unwrap().unwrap();
            assert!(q.answer.is_none(), "{q:?}");
        }
    };

    // Not linked: sent to the console.
    assert_eq!(w.press("home", EVE, &keep, "eve").await, StatusCode::OK);
    let said = w.slack.became("eve").await;
    assert!(
        said.contains("not linked") && said.contains("https://maidan.example/ui/#/needs"),
        "{said}"
    );
    open(&w).await;

    // Another workspace's app names this workspace's question, in the name of
    // the account linked here. Nothing is recorded, and neither Slack is told.
    assert_eq!(w.press("away", ADA, &keep, "away").await, StatusCode::OK);
    open(&w).await;
    // A guest from another organization, and a request nobody signed.
    let guest = w.press_signed("home", "home-secret", ADA, "T0AWAY", &keep, "guest");
    assert_eq!(guest.await, StatusCode::OK);
    let forged = w.press_signed("home", "away-secret", ADA, TEAM, &keep, "forged");
    assert_eq!(forged.await, StatusCode::UNAUTHORIZED);
    open(&w).await;

    // A person who may no longer sign in does not answer from Slack either.
    w.store
        .freeze_member(w.person.member_id, w.other.member_id, None)
        .await
        .unwrap();
    assert_eq!(w.press("home", ADA, &keep, "frozen").await, StatusCode::OK);
    assert!(w.slack.became("frozen").await.contains("not linked"));
    open(&w).await;
    w.store
        .unfreeze_member(w.person.member_id, w.other.member_id)
        .await
        .unwrap();

    // One who lost the channel cannot read the task, so cannot answer on it.
    let (hidden, _) = w.asks(true, Value::Null).await;
    egress_worker::sweep_once(&w.state).await;
    let hidden_button = w.slack.buttons()[0].1.clone();
    let channel = w.store.get_thread(hidden).await.unwrap().channel_id;
    w.store
        .remove_channel_member(channel, w.person.member_id)
        .await
        .unwrap();
    assert_eq!(
        w.press("home", ADA, &hidden_button, "hidden").await,
        StatusCode::OK
    );
    assert!(w.slack.became("hidden").await.contains("no longer read"));
    assert!(w.question(hidden).await.answer.is_none());

    // The same account confirmed for somebody else now speaks for them.
    w.link(&w.other, ADA).await;
    assert_eq!(w.confirmed(&w.person).await, None);
    assert_eq!(w.press("home", ADA, &keep, "last").await, StatusCode::OK);
    let answer = w.question(thread).await.answer.expect("answered");
    assert_eq!(answer.answered_by, Some(w.other.member_id));

    let told = w.slack.updated.lock().unwrap().clone();
    assert!(told.iter().all(|(ts, _)| ts != "away" && ts != "guest"));
    assert!(w.away_slack.updated.lock().unwrap().is_empty());
}

#[tokio::test]
async fn only_a_person_links_an_account_and_only_their_own() {
    let w = World::new().await;
    let forbidden = StatusCode::FORBIDDEN;
    assert_eq!(w.ask_to_link(&w.agent, &w.agent, ADA).await, forbidden);
    assert_eq!(w.ask_to_link(&w.other, &w.person, ADA).await, forbidden);
    assert_eq!(
        w.ask_to_link(&w.person, &w.person, "C0CHANNEL").await,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(w.slack.sent(), 0);

    w.link(&w.person, ADA).await;
    // Asking again is not a way to message somebody over and over.
    assert_eq!(
        w.ask_to_link(&w.person, &w.person, EVE).await,
        StatusCode::CONFLICT
    );
    assert_eq!(w.slack.sent(), 1);
    assert_eq!(w.confirmed(&w.person).await, Some(true));

    let read = w.other.client().get(w.link_url(&w.person)).send().await;
    assert_eq!(read.unwrap().status(), forbidden);
    let gone = w.person.client().delete(w.link_url(&w.person)).send().await;
    assert_eq!(gone.unwrap().status(), StatusCode::NO_CONTENT);
    assert_eq!(w.confirmed(&w.person).await, None);
}

#[tokio::test]
async fn a_question_is_read_again_before_it_is_sent() {
    let w = World::new().await;
    w.link(&w.person, ADA).await;

    // One that would send something out is answered in the console.
    let draft = json!({ "to": "ops@example.com", "text": "We move tonight." });
    let (thread, asked) = w.asks(false, draft).await;
    egress_worker::sweep_once(&w.state).await;
    let labels: Vec<String> = w.slack.buttons().into_iter().map(|(l, _)| l).collect();
    assert_eq!(labels, ["Open in Maidan"]);
    // Nor by whoever can sign a press for a button that was never there.
    let made_up = format!("answer:{}:{}:0", thread.0, asked.id.0);
    assert_eq!(w.press("home", ADA, &made_up, "m").await, StatusCode::OK);
    assert!(w.slack.became("m").await.starts_with("Not recorded"));
    assert!(w.question(thread).await.answer.is_none());

    // Answered in the console, or the account unlinked, while it was queued.
    let sent = w.slack.sent();
    let (thread, asked) = w.asks(false, Value::Null).await;
    let answered = w
        .person
        .client()
        .post(format!("{}/threads/{}/question/answer", w.base, thread.0))
        .json(&json!({ "question_id": asked.id, "option": 0 }))
        .send()
        .await
        .unwrap();
    assert_eq!(answered.status(), StatusCode::OK);
    egress_worker::sweep_once(&w.state).await;
    assert_eq!(w.slack.sent(), sent);
    w.asks(false, Value::Null).await;
    w.store
        .remove_slack_account(w.person.member_id)
        .await
        .unwrap();
    egress_worker::sweep_once(&w.state).await;
    assert_eq!(w.slack.sent(), sent);
}
