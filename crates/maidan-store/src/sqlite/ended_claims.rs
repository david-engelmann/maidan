//! Claims that have ended, which a trigger on `maidan_threads` records (Next
//! 64), and handing each one to the trace exporter once. See the Postgres
//! twin.

use chrono::{DateTime, Utc};
use maidan_types::{ClaimLeaseId, EndedClaim, MemberId, ThreadId, WorkspaceId};
use sqlx::{Row, SqlitePool};
use uuid::Uuid;

use crate::error::StoreError;

/// See [`crate::Store::take_untraced_claims`].
pub async fn take_untraced(
    pool: &SqlitePool,
    ended_since: DateTime<Utc>,
    limit: i64,
) -> Result<Vec<EndedClaim>, StoreError> {
    let mut tx = super::tx::begin_write(pool).await?;
    let rows = sqlx::query(
        "SELECT e.lease_id, c.workspace_id, e.thread_id, e.member_id, e.claimed_at,
                e.acknowledged_at, e.ended_at, e.ended_as
         FROM maidan_ended_claims e
         JOIN maidan_threads t ON t.id = e.thread_id
         JOIN maidan_channels c ON c.id = t.channel_id
         WHERE e.traced_at IS NULL AND e.ended_at >= ?1
         ORDER BY e.ended_at, e.lease_id
         LIMIT ?2",
    )
    .bind(ended_since.to_rfc3339())
    .bind(limit)
    .fetch_all(&mut *tx)
    .await?;
    let mut claims = Vec::with_capacity(rows.len());
    for row in &rows {
        let lease_id: Uuid = row.get("lease_id");
        sqlx::query("UPDATE maidan_ended_claims SET traced_at = ?2 WHERE lease_id = ?1")
            .bind(lease_id)
            .bind(Utc::now().to_rfc3339())
            .execute(&mut *tx)
            .await?;
        let claimed_at: DateTime<Utc> = row.get("claimed_at");
        claims.push(EndedClaim {
            lease_id: ClaimLeaseId(lease_id),
            workspace_id: WorkspaceId(row.get("workspace_id")),
            thread_id: ThreadId(row.get("thread_id")),
            member_id: MemberId(row.get("member_id")),
            claimed_at,
            acknowledged_at: row.get("acknowledged_at"),
            // The two are stamped by different clocks on some paths.
            ended_at: row.get::<DateTime<Utc>, _>("ended_at").max(claimed_at),
            ended_as: row
                .get::<String, _>("ended_as")
                .parse()
                .map_err(StoreError::InvalidInput)?,
        });
    }
    tx.commit().await?;
    Ok(claims)
}
