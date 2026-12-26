//! Run records (Next 63): the transcript kept beside a claim, and the list of
//! a thread's claims it is read from. See `crates/maidan-types/src/run_record.rs`.

use chrono::{DateTime, Utc};
use maidan_types::{
    ClaimLeaseId, MemberId, NewArtifact, NewAuditEvent, RunRecord, ThreadId, ThreadRun,
    WorkspaceId, WorkspaceRunRecords, MAX_THREAD_RUNS,
};
use sqlx::{Row, SqlitePool};
use uuid::Uuid;

use crate::claim_grace::ClaimGrace;
use crate::error::StoreError;

/// Whether the workspace keeps run records.
pub async fn setting(
    pool: &SqlitePool,
    workspace_id: WorkspaceId,
) -> Result<WorkspaceRunRecords, StoreError> {
    let enabled: Option<bool> =
        sqlx::query_scalar("SELECT run_records FROM maidan_workspaces WHERE id = ?1")
            .bind(workspace_id.0)
            .fetch_optional(pool)
            .await?;
    let enabled = enabled.ok_or(StoreError::NotFound)?;
    Ok(WorkspaceRunRecords { enabled })
}

/// Turn run records on or off, with the audit row in the same transaction.
/// Records already kept stay.
pub async fn set(
    pool: &SqlitePool,
    workspace_id: WorkspaceId,
    setting: WorkspaceRunRecords,
    audit: NewAuditEvent,
) -> Result<(), StoreError> {
    let mut tx = super::tx::begin_write(pool).await?;
    let updated = sqlx::query("UPDATE maidan_workspaces SET run_records = ?2 WHERE id = ?1")
        .bind(workspace_id.0)
        .bind(setting.enabled)
        .execute(&mut *tx)
        .await?;
    if updated.rows_affected() == 0 {
        return Err(StoreError::NotFound);
    }
    super::audit::append_scoped(&mut tx, workspace_id, audit).await?;
    tx.commit().await?;
    Ok(())
}

/// Keep `transcript`, whose bytes the caller has stored, for the claim
/// `lease_id`. See [`crate::Store::keep_run_record`].
pub async fn keep(
    pool: &SqlitePool,
    grace: &ClaimGrace,
    thread_id: ThreadId,
    member_id: MemberId,
    lease_id: ClaimLeaseId,
    transcript: NewArtifact,
) -> Result<RunRecord, StoreError> {
    let now = crate::clock::db_now();
    let mut tx = super::artifacts::begin_sha_write(pool, &transcript.sha256).await?;
    // A claim that is being released or taken over is waited for, then refused.
    let held = sqlx::query(
        "UPDATE maidan_threads SET updated_at = ?4
         WHERE id = ?1 AND assignee_id = ?2 AND claim_lease_id = ?3 AND tombstoned_at IS NULL
           AND (assignment_expires_at IS NULL OR assignment_expires_at >= ?5)",
    )
    .bind(thread_id.0)
    .bind(member_id.0)
    .bind(lease_id.0)
    .bind(now.to_rfc3339())
    .bind(grace.lease_clock(Utc::now()).to_rfc3339())
    .execute(&mut *tx)
    .await?
    .rows_affected()
        > 0;
    if !held {
        tx.rollback().await?;
        return Err(super::threads::fence_refusal(pool, thread_id, lease_id).await?);
    }
    let row = sqlx::query(
        "SELECT w.id, w.run_records FROM maidan_threads t
         JOIN maidan_channels c ON c.id = t.channel_id
         JOIN maidan_workspaces w ON w.id = c.workspace_id
         WHERE t.id = ?1",
    )
    .bind(thread_id.0)
    .fetch_one(&mut *tx)
    .await?;
    if !row.get::<bool, _>("run_records") {
        return Err(StoreError::Conflict(crate::RUN_RECORDS_OFF.into()));
    }
    let workspace_id = WorkspaceId(row.get::<Uuid, _>("id"));
    super::artifacts::hold_in_tx(&mut tx, workspace_id, &transcript).await?;
    sqlx::query(
        "INSERT INTO maidan_run_records
             (lease_id, thread_id, member_id, sha256, size_bytes, recorded_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT (lease_id) DO NOTHING",
    )
    .bind(lease_id.0)
    .bind(thread_id.0)
    .bind(member_id.0)
    .bind(&transcript.sha256)
    .bind(transcript.size_bytes)
    .bind(now.to_rfc3339())
    .execute(&mut *tx)
    .await?;
    let kept = sqlx::query(
        "SELECT sha256, size_bytes, recorded_at FROM maidan_run_records WHERE lease_id = ?1",
    )
    .bind(lease_id.0)
    .fetch_one(&mut *tx)
    .await?;
    let kept = RunRecord {
        sha256: kept.get("sha256"),
        size_bytes: kept.get("size_bytes"),
        recorded_at: kept.get("recorded_at"),
    };
    // The same transcript again is a retry whose answer was lost.
    if kept.sha256 != transcript.sha256 {
        return Err(StoreError::Conflict(
            "this claim already has a run record".into(),
        ));
    }
    tx.commit().await?;
    Ok(kept)
}

/// The thread's claims, newest first, each with the transcript it left.
pub async fn list(pool: &SqlitePool, thread_id: ThreadId) -> Result<Vec<ThreadRun>, StoreError> {
    let rows = sqlx::query(
        "WITH runs AS (
             SELECT thread_id, lease_id, member_id, claimed_at, acknowledged_at, ended_at, ended_as
             FROM maidan_ended_claims WHERE thread_id = ?1
             UNION ALL
             SELECT id, claim_lease_id, assignee_id, claimed_at, work_started_at, NULL, NULL
             FROM maidan_threads
             WHERE id = ?1 AND claim_lease_id IS NOT NULL AND assignee_id IS NOT NULL
               AND claimed_at IS NOT NULL
         )
         SELECT runs.member_id, runs.claimed_at, runs.acknowledged_at, runs.ended_at,
                runs.ended_as, r.sha256, r.size_bytes, r.recorded_at
         FROM runs
         JOIN maidan_threads t ON t.id = runs.thread_id
         JOIN maidan_channels c ON c.id = t.channel_id
         LEFT JOIN maidan_run_records r ON r.lease_id = runs.lease_id
              AND EXISTS (SELECT 1 FROM maidan_artifact_refs a
                          WHERE a.workspace_id = c.workspace_id AND a.sha256 = r.sha256)
         ORDER BY runs.claimed_at DESC, runs.lease_id
         LIMIT ?2",
    )
    .bind(thread_id.0)
    .bind(MAX_THREAD_RUNS)
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| {
            let claimed_at: DateTime<Utc> = row.get("claimed_at");
            let ended_as: Option<String> = row.get("ended_as");
            Ok(ThreadRun {
                member_id: MemberId(row.get::<Uuid, _>("member_id")),
                claimed_at,
                acknowledged_at: row.get("acknowledged_at"),
                // The two are stamped by different clocks on some paths.
                ended_at: row
                    .get::<Option<DateTime<Utc>>, _>("ended_at")
                    .map(|ended| ended.max(claimed_at)),
                ended_as: ended_as
                    .map(|raw| raw.parse())
                    .transpose()
                    .map_err(StoreError::InvalidInput)?,
                record: row
                    .get::<Option<String>, _>("sha256")
                    .map(|sha256| RunRecord {
                        sha256,
                        size_bytes: row.get("size_bytes"),
                        recorded_at: row.get("recorded_at"),
                    }),
            })
        })
        .collect()
}
