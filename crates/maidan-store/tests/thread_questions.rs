//! A question an agent asks a person on a task, on both backends (Next 60):
//! what replaces it, who takes it back, who may answer it and how often, and
//! that the answer is there for whoever holds the task when it comes.

use std::time::Duration;

use maidan_fsm::ThreadAction;
use maidan_store::{prelude::*, run_postgres_migrations, run_sqlite_migrations, StoreError};
use maidan_types::*;
use sqlx::postgres::PgPoolOptions;
use testcontainers::{runners::AsyncRunner, ImageExt};
use testcontainers_modules::postgres::Postgres;

fn ask(first: &str, second: &str) -> QuestionAsk {
    let option = |label: &str| QuestionOption {
        label: label.into(),
        detail: Some(format!("what {label} means")),
    };
    QuestionAsk {
        why_now: "the migration runs next".into(),
        options: vec![option(first), option(second)],
        links: vec!["https://example.com/plan".into()],
        draft: Some(OutgoingDraft {
            to: "ops@example.com".into(),
            text: "We move tonight.".into(),
        }),
    }
}

struct Room {
    workspace: WorkspaceId,
    channel: ChannelId,
    agent: MemberId,
    person: MemberId,
}

impl Room {
    async fn new(store: &dyn Store, name: &str) -> Self {
        let workspace = store
            .create_workspace(NewWorkspace { name: name.into() })
            .await
            .expect("workspace")
            .id;
        let mut members = Vec::new();
        for (handle, kind) in [("agent", MemberKind::Agent), ("person", MemberKind::Human)] {
            let member = store
                .create_member(NewMember {
                    workspace_id: workspace,
                    handle: handle.into(),
                    display_name: None,
                    kind,
                })
                .await
                .expect("member");
            members.push(member.id);
        }
        let channel = store
            .create_channel(NewChannel {
                workspace_id: workspace,
                name: "work".into(),
                topic: None,
                private: false,
            })
            .await
            .expect("channel")
            .id;
        Self {
            workspace,
            channel,
            agent: members[0],
            person: members[1],
        }
    }

    async fn task(&self, store: &dyn Store, title: &str, holder: MemberId) -> ThreadId {
        let thread = store
            .create_thread(NewThread {
                channel_id: self.channel,
                parent_thread_id: None,
                title: Some(title.into()),
                description: None,
                created_by: None,
            })
            .await
            .expect("thread")
            .id;
        store.claim_thread(thread, holder).await.expect("claim");
        thread
    }

    async fn open(&self, store: &dyn Store) -> Vec<ThreadId> {
        store
            .list_open_thread_questions(self.workspace)
            .await
            .expect("list")
            .into_iter()
            .map(|(thread, ..)| thread)
            .collect()
    }
}

async fn declare(
    store: &dyn Store,
    thread: ThreadId,
    by: MemberId,
    status: DeclaredStatus,
    note: &str,
    step: Option<QuestionStep>,
) -> Result<Option<ThreadQuestion>, StoreError> {
    store
        .declare_thread_status_with(thread, status, note.into(), by, step)
        .await
        .map(|(declared, _)| declared.question)
}

async fn put(store: &dyn Store, thread: ThreadId, by: MemberId, note: &str) -> ThreadQuestion {
    let step = Some(QuestionStep::Ask(ask("Keep v1", "Move to v2")));
    declare(store, thread, by, DeclaredStatus::NeedsInput, note, step)
        .await
        .expect("ask")
        .expect("the question as stored")
}

fn pick(option: u8) -> NewQuestionAnswer {
    NewQuestionAnswer {
        option: Some(option),
        text: None,
    }
}

async fn say(store: &dyn Store, thread: ThreadId, author: MemberId, body: &str) -> Message {
    store
        .post_message(NewMessage {
            thread_id: thread,
            author_id: author,
            body: body.into(),
            metadata: serde_json::json!({}),
            content: None,
        })
        .await
        .expect("message")
}

async fn read(store: &dyn Store, thread: ThreadId) -> Option<ThreadQuestion> {
    store.get_thread_question(thread).await.expect("read")
}

fn refused<T: std::fmt::Debug>(answer: Result<T, StoreError>, why: &str) {
    assert!(
        matches!(&answer, Err(StoreError::Conflict(m)) if m.contains(why)),
        "{answer:?} is not a refusal saying {why:?}"
    );
}

async fn one_click_answers_and_the_holder_confirms(store: &dyn Store) {
    let room = Room::new(store, "answers").await;
    let thread = room.task(store, "schema", room.agent).await;
    let asked = put(store, thread, room.agent, "Which schema?").await;
    assert_eq!(asked.question, "Which schema?");
    assert_eq!(asked.ask, ask("Keep v1", "Move to v2"));
    assert_eq!((asked.asked_by, &asked.answer), (room.agent, &None));
    assert_eq!(read(store, thread).await.as_ref(), Some(&asked));
    assert_eq!(room.open(store).await, [thread]);

    let confirm = Some(QuestionStep::Received(asked.id));
    let early = declare(
        store,
        thread,
        room.agent,
        DeclaredStatus::Working,
        "on",
        confirm.clone(),
    )
    .await;
    refused(early, "no answer to confirm");

    let none = store
        .answer_thread_question(thread, asked.id, pick(2), room.person, None, None)
        .await;
    assert!(matches!(none, Err(StoreError::InvalidInput(_))), "{none:?}");
    let own = store
        .answer_thread_question(thread, asked.id, pick(0), room.agent, None, None)
        .await;
    refused(own, "whoever asked");
    assert_eq!(
        read(store, thread).await.as_ref(),
        Some(&asked),
        "untouched"
    );
    assert!(store.get_thread_status(thread).await.unwrap().is_some());

    let answer = NewQuestionAnswer {
        option: Some(1),
        text: Some("until Friday".into()),
    };
    let (answered, message, stored) = store
        .answer_thread_question(thread, asked.id, answer, room.person, None, None)
        .await
        .expect("answer");
    assert_eq!(message.body, "Move to v2\n\nuntil Friday");
    assert_eq!(message.author_id, room.person);
    assert_eq!(
        message.metadata["answers_question"],
        serde_json::json!(asked.id)
    );
    assert_eq!(stored.kind, EventKind::MessagePosted);
    let said = answered.answer.clone().expect("answered");
    assert_eq!(
        (said.option, said.label.as_deref(), said.message_id),
        (Some(1), Some("Move to v2"), Some(message.id))
    );
    assert_eq!(
        (said.answered_by, said.received_at),
        (Some(room.person), None)
    );
    assert_eq!(read(store, thread).await.as_ref(), Some(&answered));
    assert!(store.get_thread_status(thread).await.unwrap().is_none());
    assert!(room.open(store).await.is_empty(), "it waits on nobody");

    let again = store
        .answer_thread_question(thread, asked.id, pick(0), room.person, None, None)
        .await;
    refused(again, "already answered");

    let first = declare(
        store,
        thread,
        room.agent,
        DeclaredStatus::Working,
        "moving to v2",
        confirm.clone(),
    )
    .await
    .expect("confirm")
    .and_then(|q| q.answer)
    .and_then(|a| a.received_at)
    .expect("received");
    tokio::time::sleep(Duration::from_millis(5)).await;
    let second = declare(
        store,
        thread,
        room.agent,
        DeclaredStatus::Done,
        "moved",
        confirm,
    )
    .await
    .expect("confirm twice")
    .and_then(|q| q.answer)
    .and_then(|a| a.received_at);
    assert_eq!(second, Some(first), "the first confirmation stands");
    declare(
        store,
        thread,
        room.agent,
        DeclaredStatus::Done,
        "moved",
        None,
    )
    .await
    .expect("declare");
    assert!(
        read(store, thread)
            .await
            .is_some_and(|q| q.answer.is_some()),
        "an answer outlives what the agent declares next"
    );
}

async fn a_question_ends_when_its_asker_moves_on(store: &dyn Store) {
    let room = Room::new(store, "ends").await;
    let thread = room.task(store, "schema", room.agent).await;
    let first = put(store, thread, room.agent, "Which schema?").await;

    declare(
        store,
        thread,
        room.agent,
        DeclaredStatus::NeedsInput,
        "Which schema?",
        None,
    )
    .await
    .expect("declare again");
    assert_eq!(
        read(store, thread).await,
        Some(first.clone()),
        "asking the same thing again keeps the question"
    );

    store
        .set_thread_owner(thread, Some(room.person))
        .await
        .expect("owner");
    declare(
        store,
        thread,
        room.person,
        DeclaredStatus::Blocked,
        "waits for the freeze",
        None,
    )
    .await
    .expect("owner's word");
    assert_eq!(
        read(store, thread).await,
        Some(first.clone()),
        "only the asker takes its question back"
    );

    let second = put(store, thread, room.agent, "Which region?").await;
    assert_ne!(second.id, first.id);
    let old = store
        .answer_thread_question(thread, first.id, pick(0), room.person, None, None)
        .await;
    refused(old, "taken back or replaced");
    assert_eq!(read(store, thread).await, Some(second.clone()));

    declare(
        store,
        thread,
        room.agent,
        DeclaredStatus::Working,
        "found it in the docs",
        None,
    )
    .await
    .expect("move on");
    assert_eq!(read(store, thread).await, None);
    let gone = store
        .answer_thread_question(thread, second.id, pick(0), room.person, None, None)
        .await;
    refused(gone, "taken back or replaced");
    assert_eq!(
        store
            .list_messages(thread, 10)
            .await
            .expect("messages")
            .len(),
        0,
        "a refused answer posts nothing"
    );
}

async fn a_message_answers_the_question_that_was_open_when_it_was_written(store: &dyn Store) {
    let room = Room::new(store, "words").await;
    let thread = room.task(store, "schema", room.agent).await;
    let before = say(store, thread, room.person, "how is it going?").await;
    tokio::time::sleep(Duration::from_millis(5)).await;
    let asked = put(store, thread, room.agent, "Which schema?").await;
    let mine = say(store, thread, room.agent, "context: both work").await;
    for (message, why) in [
        (&before, "written before it was asked"),
        (&mine, "its asker's"),
    ] {
        let took = store.answer_thread_question_by_message(message).await;
        assert!(!took.expect("message"), "{why}");
    }
    assert_eq!(read(store, thread).await, Some(asked.clone()));

    let reply = say(store, thread, room.person, "neither, ask Sam").await;
    assert!(store
        .answer_thread_question_by_message(&reply)
        .await
        .unwrap());
    let said = read(store, thread).await.unwrap().answer.unwrap();
    assert_eq!(
        (said.option, said.label),
        (None, None),
        "no option was picked"
    );
    assert_eq!(said.message_id, Some(reply.id));
    assert_eq!(said.answered_by, Some(room.person));

    let later = say(store, thread, room.person, "and thanks").await;
    assert!(!store
        .answer_thread_question_by_message(&later)
        .await
        .unwrap());
    let kept = read(store, thread).await.unwrap().answer.unwrap();
    assert_eq!(kept.message_id, Some(reply.id), "the first answer stands");
}

async fn the_open_list_is_one_workspaces_agents_live_questions(store: &dyn Store) {
    let (ours, theirs) = (
        Room::new(store, "ours").await,
        Room::new(store, "theirs").await,
    );
    let first = ours.task(store, "first", ours.agent).await;
    put(store, first, ours.agent, "First?").await;
    tokio::time::sleep(Duration::from_millis(5)).await;
    let second = ours.task(store, "second", ours.agent).await;
    put(store, second, ours.agent, "Second?").await;
    let closed = ours.task(store, "closed", ours.agent).await;
    let on_closed = put(store, closed, ours.agent, "Closed?").await;
    for action in [ThreadAction::StartReview, ThreadAction::Close] {
        store
            .transition_thread(closed, ours.agent, action)
            .await
            .expect("close");
    }
    let by_person = ours.task(store, "a person's", ours.person).await;
    put(store, by_person, ours.person, "Mine?").await;
    let elsewhere = theirs.task(store, "elsewhere", theirs.agent).await;
    put(store, elsewhere, theirs.agent, "Theirs?").await;

    assert_eq!(ours.open(store).await, [first, second]);
    assert_eq!(theirs.open(store).await, [elsewhere]);

    // A closed task still takes messages, so its question still takes an
    // answer; it only stops asking for one.
    store
        .answer_thread_question(closed, on_closed.id, pick(0), ours.person, None, None)
        .await
        .expect("a late answer on a closed task");
}

async fn run_suite(store: &dyn Store) {
    one_click_answers_and_the_holder_confirms(store).await;
    a_question_ends_when_its_asker_moves_on(store).await;
    a_message_answers_the_question_that_was_open_when_it_was_written(store).await;
    the_open_list_is_one_workspaces_agents_live_questions(store).await;
}

#[tokio::test]
async fn a_question_reaches_a_person_and_its_answer_the_holder_on_sqlite() {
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
async fn a_question_reaches_a_person_and_its_answer_the_holder_on_postgres() {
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
    let store = PostgresStore::for_tests(pool);
    run_suite(&store).await;
    two_people_at_once_get_one_answer(&store).await;
}

async fn two_people_at_once_get_one_answer(store: &dyn Store) {
    let room = Room::new(store, "race").await;
    let other = store
        .create_member(NewMember {
            workspace_id: room.workspace,
            handle: "other".into(),
            display_name: None,
            kind: MemberKind::Human,
        })
        .await
        .expect("member")
        .id;
    for round in 0..10 {
        let thread = room.task(store, &format!("race {round}"), room.agent).await;
        let asked = put(store, thread, room.agent, "Which?").await;
        let (a, b) = tokio::join!(
            store.answer_thread_question(thread, asked.id, pick(0), room.person, None, None),
            store.answer_thread_question(thread, asked.id, pick(1), other, None, None),
        );
        assert_eq!(
            usize::from(a.is_ok()) + usize::from(b.is_ok()),
            1,
            "round {round}: {a:?} {b:?}"
        );
        let posted = store.list_messages(thread, 10).await.expect("list");
        assert_eq!(posted.len(), 1, "round {round}: one answer, one message");
    }
}
