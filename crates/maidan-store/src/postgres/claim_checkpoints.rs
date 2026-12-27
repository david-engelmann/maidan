//! Where the work on a task stands, as the last claim holder that wrote one
//! left it (Next 53): the `maidan_claim_checkpoints` side table, one row a
//! thread. A release or a lapse leaves the row, which is its whole purpose.

use maidan_types::{
    ClaimCheckpoint, ClaimLeaseId, MemberId, NewClaimCheckpoint, ThreadId, CHECKPOINT_PROVENANCE,
};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::claim_grace::ClaimGrace;
use crate::error::StoreError;

/// Replace the thread's checkpoint. Only the holder of the live claim writes
/// one, under the fence `acknowledge_claim` checks. The thread's row is
/// updated first, so a claim that is being released or taken over is waited
/// for and then refused, and a stale holder cannot overwrite its successor's.
pub async fn write(
    pool: &PgPool,
    grace: &ClaimGrace,
    thread_id: ThreadId,
    member_id: MemberId,
    lease_id: ClaimLeaseId,
    checkpoint: NewClaimCheckpoint,
) -> Result<ClaimCheckpoint, StoreError> {
    let now = crate::clock::db_now();
    let mut tx = pool.begin().await?;
    let held = sqlx::query(
        "UPDATE maidan_threads SET updated_at = $4
         WHERE id = $1 AND assignee_id = $2 AND claim_lease_id = $3 AND tombstoned_at IS NULL
           AND (assignment_expires_at IS NULL OR assignment_expires_at >= $5)",
    )
    .bind(thread_id.0)
    .bind(member_id.0)
    .bind(lease_id.0)
    .bind(now)
    .bind(grace.lease_clock(chrono::Utc::now()))
    .execute(&mut *tx)
    .await?
    .rows_affected()
        > 0;
    if !held {
        tx.rollback().await?;
        return Err(super::threads::fence_refusal(pool, thread_id, lease_id).await?);
    }
    sqlx::query(
        "INSERT INTO maidan_claim_checkpoints
             (thread_id, written_by, lease_id, done, remaining, next_step, branch, head_sha, written_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
         ON CONFLICT (thread_id) DO UPDATE SET
             written_by = EXCLUDED.written_by, lease_id = EXCLUDED.lease_id,
             done = EXCLUDED.done, remaining = EXCLUDED.remaining,
             next_step = EXCLUDED.next_step, branch = EXCLUDED.branch,
             head_sha = EXCLUDED.head_sha, written_at = EXCLUDED.written_at",
    )
    .bind(thread_id.0)
    .bind(member_id.0)
    .bind(lease_id.0)
    .bind(&checkpoint.done)
    .bind(&checkpoint.remaining)
    .bind(&checkpoint.next_step)
    .bind(&checkpoint.branch)
    .bind(&checkpoint.head_sha)
    .bind(now)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(ClaimCheckpoint {
        done: checkpoint.done,
        remaining: checkpoint.remaining,
        next_step: checkpoint.next_step,
        branch: checkpoint.branch,
        head_sha: checkpoint.head_sha,
        written_by: member_id,
        written_at: now,
        current_claim: true,
        provenance: CHECKPOINT_PROVENANCE.into(),
    })
}

/// The thread's checkpoint, or `None` when nobody wrote one.
pub async fn get(
    pool: &PgPool,
    thread_id: ThreadId,
) -> Result<Option<ClaimCheckpoint>, StoreError> {
    let row = sqlx::query(
        "SELECT c.done, c.remaining, c.next_step, c.branch, c.head_sha, c.written_by, c.written_at,
                (t.claim_lease_id IS NOT NULL AND t.claim_lease_id = c.lease_id) AS current_claim
         FROM maidan_claim_checkpoints c
         JOIN maidan_threads t ON t.id = c.thread_id
         WHERE c.thread_id = $1",
    )
    .bind(thread_id.0)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|row| ClaimCheckpoint {
        done: row.get("done"),
        remaining: row.get("remaining"),
        next_step: row.get("next_step"),
        branch: row.get("branch"),
        head_sha: row.get("head_sha"),
        written_by: MemberId(row.get::<Uuid, _>("written_by")),
        written_at: row.get("written_at"),
        current_claim: row.get("current_claim"),
        provenance: CHECKPOINT_PROVENANCE.into(),
    }))
}
