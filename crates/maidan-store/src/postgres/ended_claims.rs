//! Claims that have ended, which a trigger on `maidan_threads` records (Next
//! 64), and handing each one to the trace exporter once.

use chrono::{DateTime, Utc};
use maidan_types::{ClaimLeaseId, EndedClaim, MemberId, ThreadId, WorkspaceId};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::error::StoreError;

/// See [`crate::Store::take_untraced_claims`].
pub async fn take_untraced(
    pool: &PgPool,
    ended_since: DateTime<Utc>,
    limit: i64,
) -> Result<Vec<EndedClaim>, StoreError> {
    let rows = sqlx::query(
        "WITH due AS (
             SELECT lease_id FROM maidan_ended_claims
             WHERE traced_at IS NULL AND ended_at >= $1
             ORDER BY ended_at, lease_id
             LIMIT $2
             FOR UPDATE SKIP LOCKED
         )
         UPDATE maidan_ended_claims e SET traced_at = now()
         FROM due, maidan_threads t, maidan_channels c
         WHERE e.lease_id = due.lease_id AND t.id = e.thread_id AND c.id = t.channel_id
         RETURNING e.lease_id, c.workspace_id, e.thread_id, e.member_id, e.claimed_at,
                   e.acknowledged_at, e.ended_at, e.ended_as",
    )
    .bind(ended_since)
    .bind(limit)
    .fetch_all(pool)
    .await?;
    let mut claims = rows
        .iter()
        .map(|row| {
            let claimed_at: DateTime<Utc> = row.get("claimed_at");
            Ok(EndedClaim {
                lease_id: ClaimLeaseId(row.get::<Uuid, _>("lease_id")),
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
            })
        })
        .collect::<Result<Vec<_>, StoreError>>()?;
    claims.sort_by_key(|claim| (claim.ended_at, claim.lease_id.0));
    Ok(claims)
}
