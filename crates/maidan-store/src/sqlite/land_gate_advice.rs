//! Advice at the land gate, kept. See the Postgres twin.

use maidan_types::{
    LandGateAdviceRecord, MemberId, NewLandGateAdvice, ThreadId, WorkspaceId, DM_CHANNEL_NAME,
};
use sqlx::{Row, SqlitePool};

use crate::error::StoreError;
use crate::land_gate_advice::{count, select, Stored};
use crate::thread_access::readable_thread;

fn row_to_record(row: &sqlx::sqlite::SqliteRow) -> Result<LandGateAdviceRecord, StoreError> {
    Stored {
        id: row.get("id"),
        thread_id: row.get("thread_id"),
        provider: row.get("provider"),
        model: row.get("model"),
        land: row.get("land"),
        reasons: serde_json::from_str(row.get("reasons"))?,
        answers: serde_json::from_str(row.get("answers"))?,
        questions_sha256: row.get("questions_sha256"),
        packet_sha256: row.get("packet_sha256"),
        repo: row.get("repo"),
        pull_number: row.get("pull_number"),
        head_sha: row.get("head_sha"),
        key_source: row.get("key_source"),
        input_tokens: row.get("input_tokens"),
        output_tokens: row.get("output_tokens"),
        latency_ms: row.get("latency_ms"),
        asked_by: row.get("asked_by"),
        asked_actor_id: row.get("asked_actor_id"),
        recorded_at: row.get("recorded_at"),
        review: row.get("review"),
        reviewed_at: row.get("reviewed_at"),
        land_gate: row.get("land_gate"),
        land_gate_at: row.get("land_gate_at"),
        ci: row.get("ci"),
        merged_at: row.get("merged_at"),
        reverted_at: row.get("reverted_at"),
    }
    .read()
}

/// Keep one answer, asked by the current request's principal. Its id.
pub async fn record(pool: &SqlitePool, new: &NewLandGateAdvice) -> Result<i64, StoreError> {
    let asked = crate::attribution::current_attribution();
    let id = sqlx::query_scalar(
        "INSERT INTO maidan_land_gate_advice
             (workspace_id, thread_id, asked_by, asked_actor_id, provider, model, land, reasons,
              answers, questions_sha256, packet_sha256, repo, pull_number, head_sha, key_source,
              input_tokens, output_tokens, latency_ms, recorded_at, ci_status)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, LOWER(?14), ?15, ?16, ?17, ?18, ?19,
                 (SELECT ci.status FROM maidan_pull_ci ci
                  WHERE ci.workspace_id = ?1 AND ci.repo = ?12 AND ci.pull_number = ?13
                    AND LOWER(ci.head_sha) = LOWER(?14)))
         RETURNING id",
    )
    .bind(new.workspace_id.0)
    .bind(new.thread_id.0)
    .bind(asked.map(|a| a.subject_id.0))
    .bind(asked.filter(|a| a.is_delegated()).map(|a| a.actor_id.0))
    .bind(&new.provider)
    .bind(&new.model)
    .bind(new.land.as_str())
    .bind(serde_json::to_string(&new.reasons)?)
    .bind(serde_json::to_string(&new.answers)?)
    .bind(&new.questions_sha256)
    .bind(&new.packet_sha256)
    .bind(new.head.as_ref().map(|h| h.repo.as_str()))
    .bind(new.head.as_ref().map(|h| h.pull_number))
    .bind(new.head.as_ref().map(|h| h.head_sha.as_str()))
    .bind(&new.key_source)
    .bind(count(new.input_tokens))
    .bind(count(new.output_tokens))
    .bind(count(new.latency_ms))
    .bind(crate::clock::db_now().to_rfc3339())
    .fetch_one(pool)
    .await?;
    Ok(id)
}

/// Every answer kept about a thread, oldest first.
pub async fn for_thread(
    pool: &SqlitePool,
    thread_id: ThreadId,
) -> Result<Vec<LandGateAdviceRecord>, StoreError> {
    let rows = sqlx::query(&format!(
        "{} WHERE a.thread_id = ?1 ORDER BY a.id",
        select()
    ))
    .bind(thread_id.0)
    .fetch_all(pool)
    .await?;
    rows.iter().map(row_to_record).collect()
}

/// A workspace's kept answers on the threads `readable_by` may read, oldest
/// first, past `after`.
pub async fn for_workspace(
    pool: &SqlitePool,
    workspace_id: WorkspaceId,
    readable_by: MemberId,
    after: i64,
    limit: i64,
) -> Result<Vec<LandGateAdviceRecord>, StoreError> {
    let readable = readable_thread("a.thread_id", "?1", "?2", "?3");
    let rows = sqlx::query(&format!(
        "{} WHERE a.workspace_id = ?1 AND a.id > ?4 AND {readable} ORDER BY a.id LIMIT ?5",
        select()
    ))
    .bind(workspace_id.0)
    .bind(readable_by.0)
    .bind(DM_CHANNEL_NAME)
    .bind(after)
    .bind(limit)
    .fetch_all(pool)
    .await?;
    rows.iter().map(row_to_record).collect()
}
