//! Claims of a task that come to nothing, in a row: counting them, and asking
//! a person once there are [`MAX_FAILED_CLAIMS`]. The rule that stops such a
//! task being offered is [`crate::claimability::spent`].

use maidan_types::{
    failed_claims_prompt, ApprovalGateKind, ChannelId, Event, MemberId, StoredEvent, ThreadId,
    WorkspaceId, FAILED_CLAIMS_CLAIM_REFUSAL, FAILED_CLAIMS_HELD_REASON, MAX_FAILED_CLAIMS,
};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::claimability;
use crate::error::StoreError;

/// Count one more failed claim of `thread_id`, on the transaction that ends
/// the claim. Only while the thread is open: a claim held into review that
/// lapses there had already handed its work over.
pub(crate) async fn count_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    thread_id: ThreadId,
) -> Result<(), StoreError> {
    sqlx::query(
        "UPDATE maidan_threads SET failed_claims = failed_claims + 1
         WHERE id = $1 AND state = 'open'",
    )
    .bind(thread_id.0)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Start the count again: a claim of `thread_id` left something behind.
pub(crate) async fn clear_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    thread_id: ThreadId,
) -> Result<(), StoreError> {
    sqlx::query("UPDATE maidan_threads SET failed_claims = 0 WHERE id = $1 AND failed_claims <> 0")
        .bind(thread_id.0)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

/// A person decided about `thread_id`'s failed claims: forget them. That is
/// the count, and what each failure left against the member who let go: its
/// backoff and its `unworkable` decline. Otherwise a task every seat had
/// declined would be put back in a queue that offers it to none of them.
pub(crate) async fn forget_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    thread_id: ThreadId,
) -> Result<(), StoreError> {
    clear_in_tx(tx, thread_id).await?;
    sqlx::query(
        "UPDATE maidan_thread_workers SET empty_releases = 0, reclaim_after = NULL
         WHERE thread_id = $1",
    )
    .bind(thread_id.0)
    .execute(&mut **tx)
    .await?;
    sqlx::query("DELETE FROM maidan_claim_declines WHERE thread_id = $1 AND reason = 'unworkable'")
        .bind(thread_id.0)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

/// Refuse an explicit claim or assignment of a thread at the limit, asked
/// about yet or not, and of one a person declined to offer again. A change of
/// state forgets the failures but answers no gate, so one still waiting for a
/// person refuses too.
pub(crate) async fn refuse_claim(
    conn: &mut sqlx::PgConnection,
    thread_id: ThreadId,
) -> Result<(), StoreError> {
    let held: bool = sqlx::query_scalar(&format!(
        "SELECT EXISTS (SELECT 1 FROM maidan_threads cand
                        WHERE cand.id = $1 AND ({} OR {}))
             OR EXISTS (SELECT 1 FROM maidan_thread_unclaimable
                        WHERE thread_id = $1 AND reason = $2)",
        claimability::spent("$3"),
        claimability::ASKED_ABOUT_FAILED_CLAIMS,
    ))
    .bind(thread_id.0)
    .bind(FAILED_CLAIMS_HELD_REASON)
    .bind(crate::clock::db_now())
    .fetch_one(conn)
    .await?;
    if held {
        return Err(StoreError::Conflict(FAILED_CLAIMS_CLAIM_REFUSAL.into()));
    }
    Ok(())
}

/// Open a gate on up to `limit` threads at the limit that have none pending.
/// See [`crate::Store::open_failed_claim_gates`].
pub async fn open_gates(pool: &PgPool, limit: i64) -> Result<Vec<StoredEvent>, StoreError> {
    let mut tx = pool.begin().await?;
    // One replica asks at a time, and the next reads after the first commits,
    // so it sees the gates that one opened. A row lock alone does not do this:
    // the read's snapshot is older than the lock.
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('maidan.failed-claims', 0))")
        .execute(&mut *tx)
        .await?;
    let candidates = sqlx::query(&format!(
        "{} FOR UPDATE OF cand",
        claimability::unasked_spent_threads("$1")
    ))
    .bind(limit)
    .fetch_all(&mut *tx)
    .await?;
    let mut events = Vec::with_capacity(candidates.len());
    for row in &candidates {
        let thread_id = ThreadId(row.get::<Uuid, _>("id"));
        let workspace_id = WorkspaceId(row.get("workspace_id"));
        let requested_by = MemberId(row.get("asked_for"));
        let gate = super::approval_gates::open_by_server(
            &mut tx,
            workspace_id,
            thread_id,
            requested_by,
            ApprovalGateKind::FailedClaims,
            &failed_claims_prompt(i64::from(row.get::<i32, _>("failed_claims"))),
        )
        .await?;
        let event = Event::ApprovalRequested {
            occurred_at: gate.created_at,
            workspace_id,
            channel_id: Some(ChannelId(row.get("channel_id"))),
            thread_id: Some(thread_id),
            gate_id: gate.id,
            requested_by,
        };
        events.push(super::events::append_in_tx(&mut tx, &event).await?);
    }
    tx.commit().await?;
    Ok(events)
}
