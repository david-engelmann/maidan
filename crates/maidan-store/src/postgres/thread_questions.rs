//! The question an agent asked a person on a task, and its answer (Next 60).
//!
//! One row a thread. A new question replaces the last, and the asker's next
//! declaration takes back one nobody answered. A lapsed or released claim
//! leaves it open: nobody answered it, and whoever holds the task when someone
//! does needs the answer. Only a person's answer ever fills one in.

use chrono::{DateTime, Utc};
use maidan_types::{
    ContentKeyring, DmConversationId, MemberId, Message, MessageId, MessageProvenance, NewMessage,
    NewQuestionAnswer, QuestionAnswer, QuestionAsk, QuestionId, StoredEvent, ThreadId,
    ThreadQuestion, WorkspaceId,
};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::error::StoreError;
use crate::postgres::messages;

type Tx<'a> = sqlx::Transaction<'a, sqlx::Postgres>;

fn row_to_question(row: &sqlx::postgres::PgRow) -> Result<ThreadQuestion, StoreError> {
    let ask: QuestionAsk = serde_json::from_value(row.get("ask"))?;
    let option = row
        .get::<Option<i16>, _>("chosen")
        .and_then(|i| u8::try_from(i).ok());
    let answer = row
        .get::<Option<DateTime<Utc>>, _>("answered_at")
        .map(|answered_at| QuestionAnswer {
            option,
            label: option
                .and_then(|i| ask.options.get(usize::from(i)))
                .map(|o| o.label.clone()),
            message_id: row.get::<Option<Uuid>, _>("message_id").map(MessageId),
            answered_by: row.get::<Option<Uuid>, _>("answered_by").map(MemberId),
            answered_at,
            received_at: row.get("received_at"),
        });
    Ok(ThreadQuestion {
        id: QuestionId(row.get("id")),
        thread_id: ThreadId(row.get("thread_id")),
        question: row.get("question"),
        ask,
        asked_by: MemberId(row.get("asked_by")),
        asked_at: row.get("asked_at"),
        answer,
    })
}

/// Ask, on the declaration's transaction, in place of any question before it.
pub(super) async fn ask_in_tx(
    tx: &mut Tx<'_>,
    thread_id: ThreadId,
    question: &str,
    ask: &QuestionAsk,
    asked_by: MemberId,
) -> Result<ThreadQuestion, StoreError> {
    let row = sqlx::query(
        "INSERT INTO maidan_thread_questions (thread_id, id, question, ask, asked_by, asked_at)
         VALUES ($1, $2, $3, $4, $5, $6)
         ON CONFLICT (thread_id) DO UPDATE SET
             id = EXCLUDED.id, question = EXCLUDED.question, ask = EXCLUDED.ask,
             asked_by = EXCLUDED.asked_by, asked_at = EXCLUDED.asked_at,
             answered_at = NULL, answered_by = NULL, chosen = NULL, message_id = NULL,
             received_at = NULL
         RETURNING *",
    )
    .bind(thread_id.0)
    .bind(QuestionId::new().0)
    .bind(question)
    .bind(serde_json::to_value(ask)?)
    .bind(asked_by.0)
    .bind(crate::clock::db_now())
    .fetch_one(&mut **tx)
    .await?;
    row_to_question(&row)
}

/// Take back the member's own question on the thread, when nobody answered it
/// and it is not `still_asked`: what they declare now says they no longer wait
/// on it.
pub(super) async fn withdraw_in_tx(
    tx: &mut Tx<'_>,
    thread_id: ThreadId,
    asked_by: MemberId,
    still_asked: Option<&str>,
) -> Result<(), StoreError> {
    sqlx::query(
        "DELETE FROM maidan_thread_questions
         WHERE thread_id = $1 AND asked_by = $2 AND answered_at IS NULL
           AND ($3::text IS NULL OR question <> $3)",
    )
    .bind(thread_id.0)
    .bind(asked_by.0)
    .bind(still_asked)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Record that the task's holder has the answer to `id`. The first one stands.
pub(super) async fn received_in_tx(
    tx: &mut Tx<'_>,
    thread_id: ThreadId,
    id: QuestionId,
) -> Result<ThreadQuestion, StoreError> {
    let row = sqlx::query(
        "UPDATE maidan_thread_questions SET received_at = COALESCE(received_at, $3)
         WHERE thread_id = $1 AND id = $2 AND answered_at IS NOT NULL
         RETURNING *",
    )
    .bind(thread_id.0)
    .bind(id.0)
    .bind(crate::clock::db_now())
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(|| {
        StoreError::Conflict(
            "that question has no answer to confirm: read the thread's `question`".into(),
        )
    })?;
    row_to_question(&row)
}

/// A person's answer to `id`: post it on the thread in their name, record it
/// on the question and drop the declaration that waited on it, all or nothing.
/// The thread's row is locked first, so of two people who answer at once the
/// second is told so.
pub async fn answer(
    pool: &PgPool,
    keys: &ContentKeyring,
    thread_id: ThreadId,
    id: QuestionId,
    answer: NewQuestionAnswer,
    answered_by: MemberId,
    dm_conversation_id: Option<DmConversationId>,
    via: Option<MessageProvenance>,
) -> Result<(ThreadQuestion, Message, StoredEvent), StoreError> {
    let mut tx = pool.begin().await?;
    messages::refuse_post_in_tx(&mut tx, thread_id).await?;
    let asked = sqlx::query("SELECT * FROM maidan_thread_questions WHERE thread_id = $1")
        .bind(thread_id.0)
        .fetch_optional(&mut *tx)
        .await?
        .as_ref()
        .map(row_to_question)
        .transpose()?
        .filter(|q| q.id == id)
        .ok_or_else(|| {
            StoreError::Conflict("the question was taken back or replaced: read the thread".into())
        })?;
    if asked.answer.is_some() {
        return Err(StoreError::Conflict(
            "the question is already answered".into(),
        ));
    }
    if asked.asked_by == answered_by {
        return Err(StoreError::Conflict(
            "whoever asked a question does not answer it".into(),
        ));
    }
    let (option, body) = answer
        .checked(&asked.ask)
        .map_err(StoreError::InvalidInput)?;
    let new = NewMessage {
        thread_id,
        author_id: answered_by,
        body,
        metadata: serde_json::json!({ "answers_question": id, "option": option }),
        content: None,
    };
    let (message, stored) =
        messages::insert_with_event_in_tx(&mut tx, keys, new, dm_conversation_id, via.as_ref())
            .await?;
    let row = sqlx::query(
        "UPDATE maidan_thread_questions
         SET answered_at = $2, answered_by = $3, chosen = $4, message_id = $5
         WHERE thread_id = $1 RETURNING *",
    )
    .bind(thread_id.0)
    .bind(message.posted_at)
    .bind(answered_by.0)
    .bind(option.map(i16::from))
    .bind(message.id.0)
    .fetch_one(&mut *tx)
    .await?;
    let answered = row_to_question(&row)?;
    sqlx::query("DELETE FROM maidan_thread_status WHERE thread_id = $1")
        .bind(thread_id.0)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok((answered, message, stored))
}

/// Take a person's ordinary message as the answer, in their own words, to the
/// question open when they wrote it. Whether there was one.
pub async fn answer_by_message(pool: &PgPool, message: &Message) -> Result<bool, StoreError> {
    let answered = sqlx::query(
        "UPDATE maidan_thread_questions
         SET answered_at = $2, answered_by = $3, message_id = $4
         WHERE thread_id = $1 AND answered_at IS NULL AND asked_by <> $3 AND asked_at <= $2",
    )
    .bind(message.thread_id.0)
    .bind(message.posted_at)
    .bind(message.author_id.0)
    .bind(message.id.0)
    .execute(pool)
    .await?;
    Ok(answered.rows_affected() > 0)
}

/// The thread's question, answered or not.
pub async fn get(pool: &PgPool, thread_id: ThreadId) -> Result<Option<ThreadQuestion>, StoreError> {
    sqlx::query("SELECT * FROM maidan_thread_questions WHERE thread_id = $1")
        .bind(thread_id.0)
        .fetch_optional(pool)
        .await?
        .as_ref()
        .map(row_to_question)
        .transpose()
}

/// A workspace's open threads whose question no person has answered, with
/// their titles and owners, the oldest question first.
pub async fn list_open(
    pool: &PgPool,
    workspace_id: WorkspaceId,
) -> Result<Vec<(ThreadId, Option<String>, Option<MemberId>, ThreadQuestion)>, StoreError> {
    let rows = sqlx::query(
        "SELECT q.*, t.title AS t_title, t.owner_id AS t_owner
         FROM maidan_thread_questions q
         JOIN maidan_threads t ON t.id = q.thread_id
         JOIN maidan_channels c ON c.id = t.channel_id
         JOIN maidan_members m ON m.id = q.asked_by AND m.kind = 'agent'
         WHERE c.workspace_id = $1
           AND q.answered_at IS NULL
           AND t.tombstoned_at IS NULL
           AND t.state NOT IN ('closed', 'archived')
         ORDER BY q.asked_at, q.thread_id",
    )
    .bind(workspace_id.0)
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| {
            let question = row_to_question(row)?;
            let owner: Option<Uuid> = row.get("t_owner");
            Ok((
                question.thread_id,
                row.get("t_title"),
                owner.map(MemberId),
                question,
            ))
        })
        .collect()
}
