//! Claims of a task that come to nothing, in a row. See the Postgres twin.

use maidan_types::{
    failed_claims_prompt, ApprovalGateKind, ChannelId, Event, MemberId, StoredEvent, ThreadId,
    WorkspaceId, FAILED_CLAIMS_CLAIM_REFUSAL, FAILED_CLAIMS_HELD_REASON, MAX_FAILED_CLAIMS,
};
use sqlx::{Row, SqlitePool};
use uuid::Uuid;

use crate::claimability;
use crate::error::StoreError;

/// Count one more failed claim of `thread_id`, on the transaction that ends
/// the claim. See the Postgres twin.
pub(crate) async fn count_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    thread_id: ThreadId,
) -> Result<(), StoreError> {
    sqlx::query(
        "UPDATE maidan_threads SET failed_claims = failed_claims + 1
         WHERE id = ? AND state = 'open'",
    )
    .bind(thread_id.0)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Start the count again. See the Postgres twin.
pub(crate) async fn clear_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    thread_id: ThreadId,
) -> Result<(), StoreError> {
    sqlx::query("UPDATE maidan_threads SET failed_claims = 0 WHERE id = ? AND failed_claims <> 0")
        .bind(thread_id.0)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

/// A person decided about `thread_id`'s failed claims: forget them. See the
/// Postgres twin.
pub(crate) async fn forget_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    thread_id: ThreadId,
) -> Result<(), StoreError> {
    clear_in_tx(tx, thread_id).await?;
    sqlx::query(
        "UPDATE maidan_thread_workers SET empty_releases = 0, reclaim_after = NULL
         WHERE thread_id = ?",
    )
    .bind(thread_id.0)
    .execute(&mut **tx)
    .await?;
    sqlx::query("DELETE FROM maidan_claim_declines WHERE thread_id = ? AND reason = 'unworkable'")
        .bind(thread_id.0)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

/// Refuse an explicit claim or assignment of a held thread. See the Postgres
/// twin.
pub(crate) async fn refuse_claim(
    conn: &mut sqlx::SqliteConnection,
    thread_id: ThreadId,
) -> Result<(), StoreError> {
    let held: bool = sqlx::query_scalar(&format!(
        "SELECT EXISTS (SELECT 1 FROM maidan_threads cand
                        WHERE cand.id = ?1 AND ({} OR {}))
             OR EXISTS (SELECT 1 FROM maidan_thread_unclaimable
                        WHERE thread_id = ?1 AND reason = ?2)",
        claimability::spent("?3"),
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
/// See [`crate::Store::open_failed_claim_gates`]. The transaction holds
/// SQLite's write lock from its first statement, so no other call can open one
/// in between.
pub async fn open_gates(pool: &SqlitePool, limit: i64) -> Result<Vec<StoredEvent>, StoreError> {
    let mut tx = super::tx::begin_write(pool).await?;
    let candidates = sqlx::query(&claimability::unasked_spent_threads("?1"))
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
            &failed_claims_prompt(row.get::<i64, _>("failed_claims")),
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
