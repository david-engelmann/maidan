//! The read of kept land-gate advice both backends share: each answer, and
//! what became of the hand-off it was given for
//! ([`maidan_types::LandGateAdviceOutcome`]).

use chrono::{DateTime, Utc};
use maidan_types::{
    CiStatus, LandColor, LandGateAdviceOutcome, LandGateAdviceRecord, LandGateStatus, MemberId,
    ReviewDecision, ThreadId,
};
use uuid::Uuid;

use crate::error::StoreError;

/// Every column of `a`, a row of `maidan_land_gate_advice`, with its outcome.
/// SQLite holds a timestamp as the text one writer formats, which sorts as the
/// instants do; `julianday` would round two of them to the same millisecond.
///
/// A review verdict counts on the task or on a review task under it, and only
/// on the commit the answer was given for when both name one. A send-back wins
/// over an approval. A `request_changes` on the task that did not send it back
/// counts for nothing, as it did when it was given. The hand-off ends when the
/// task is next sent back, on whatever commit: a land-gate verdict recorded
/// after that is about a later one.
pub(crate) fn select() -> &'static str {
    "SELECT a.id, a.thread_id, a.provider, a.model, a.land, a.reasons, a.answers,
            a.questions_sha256, a.packet_sha256, a.repo, a.pull_number, a.head_sha,
            a.key_source, a.input_tokens, a.output_tokens, a.latency_ms,
            a.asked_by, a.asked_actor_id, a.recorded_at, a.ci_status AS ci,
            rv.decision AS review, rv.recorded_at AS reviewed_at,
            gv.status AS land_gate, gv.recorded_at AS land_gate_at,
            p.merged_at, p.reverted_at
     FROM maidan_land_gate_advice a
     LEFT JOIN maidan_thread_review_verdicts rv ON rv.id = (
         SELECT v.id FROM maidan_thread_review_verdicts v
         WHERE v.recorded_at >= a.recorded_at
           AND (a.head_sha IS NULL OR v.head_sha IS NULL OR LOWER(v.head_sha) = a.head_sha)
           AND ((v.thread_id = a.thread_id
                 AND (v.sent_back OR v.decision <> 'request_changes'))
                OR v.thread_id IN (
                    SELECT rt.id FROM maidan_threads rt
                    JOIN maidan_thread_attributes ra ON ra.thread_id = rt.id
                    WHERE rt.parent_thread_id = a.thread_id AND ra.kind = 'review'))
         ORDER BY CASE WHEN v.decision = 'request_changes' THEN 0 ELSE 1 END, v.id LIMIT 1)
     LEFT JOIN maidan_thread_land_gate_verdicts gv ON gv.id = (
         SELECT g.id FROM maidan_thread_land_gate_verdicts g
         WHERE g.thread_id = a.thread_id AND g.recorded_at >= a.recorded_at
           AND NOT EXISTS (
               SELECT 1 FROM maidan_thread_review_verdicts s
               WHERE s.thread_id = a.thread_id AND s.sent_back
                 AND s.recorded_at >= a.recorded_at AND s.recorded_at < g.recorded_at)
         ORDER BY g.id DESC LIMIT 1)
     LEFT JOIN maidan_change_pulls p ON p.workspace_id = a.workspace_id
          AND p.repo = a.repo AND p.pull_number = a.pull_number
          AND LOWER(p.merged_head_sha) = a.head_sha"
}

/// A count as the database holds it.
pub(crate) fn count(n: u64) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

/// A row of [`select`], before its words are read.
pub(crate) struct Stored {
    pub id: i64,
    pub thread_id: Uuid,
    pub provider: String,
    pub model: String,
    pub land: String,
    pub reasons: serde_json::Value,
    pub answers: serde_json::Value,
    pub questions_sha256: String,
    pub packet_sha256: String,
    pub repo: Option<String>,
    pub pull_number: Option<i64>,
    pub head_sha: Option<String>,
    pub key_source: String,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub latency_ms: i64,
    pub asked_by: Option<Uuid>,
    pub asked_actor_id: Option<Uuid>,
    pub recorded_at: DateTime<Utc>,
    pub review: Option<String>,
    pub reviewed_at: Option<DateTime<Utc>>,
    pub land_gate: Option<String>,
    pub land_gate_at: Option<DateTime<Utc>>,
    pub ci: Option<String>,
    pub merged_at: Option<DateTime<Utc>>,
    pub reverted_at: Option<DateTime<Utc>>,
}

/// `value` as `parse` reads it, or an error naming what it was meant to be.
fn word<T>(
    value: Option<String>,
    what: &str,
    parse: fn(&str) -> Option<T>,
) -> Result<Option<T>, StoreError> {
    value
        .map(|v| parse(&v).ok_or_else(|| StoreError::InvalidInput(format!("unknown {what}: {v}"))))
        .transpose()
}

impl Stored {
    pub(crate) fn read(self) -> Result<LandGateAdviceRecord, StoreError> {
        let land = LandColor::parse(&self.land).ok_or_else(|| {
            StoreError::InvalidInput(format!("unknown land color: {}", self.land))
        })?;
        Ok(LandGateAdviceRecord {
            id: self.id,
            thread_id: ThreadId(self.thread_id),
            provider: self.provider,
            model: self.model,
            land,
            reasons: serde_json::from_value(self.reasons)?,
            answers: serde_json::from_value(self.answers)?,
            questions_sha256: self.questions_sha256,
            packet_sha256: self.packet_sha256,
            repo: self.repo,
            pull_number: self.pull_number,
            head_sha: self.head_sha,
            key_source: self.key_source,
            input_tokens: self.input_tokens.unsigned_abs(),
            output_tokens: self.output_tokens.unsigned_abs(),
            latency_ms: self.latency_ms.unsigned_abs(),
            asked_by: self.asked_by.map(MemberId),
            asked_actor_id: self.asked_actor_id.map(MemberId),
            recorded_at: self.recorded_at,
            outcome: LandGateAdviceOutcome {
                review: word(self.review, "review decision", ReviewDecision::parse)?,
                reviewed_at: self.reviewed_at,
                land_gate: word(self.land_gate, "land-gate status", LandGateStatus::parse)?,
                land_gate_at: self.land_gate_at,
                ci: word(self.ci, "check status", CiStatus::parse)?,
                merged_at: self.merged_at,
                reverted_at: self.reverted_at,
            },
        })
    }
}
