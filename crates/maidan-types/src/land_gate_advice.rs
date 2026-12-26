//! Advice at the land gate, kept.
//!
//! A decision model's answers about a hand-off are stored as they were given,
//! so that whether the advice was right can be read later: what a reviewer and
//! the land gate said of the same hand-off, how the checks on its commit
//! finished, and whether it merged and was then reverted
//! ([`LandGateAdviceOutcome`]).
//!
//! A record holds what was asked and answered, never what was sent. The
//! hand-off itself is named by the digest of the bytes the model read.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::ids::{MemberId, ThreadId, WorkspaceId};
use crate::land_gate::{LandColor, LandGateStatus};
use crate::pull_ci::CiStatus;
use crate::review::ReviewDecision;

/// One of the model's answers, as it was read.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct LandGateAdviceAnswer {
    /// The question's stable name, such as `tests_passed`.
    pub id: String,
    /// The probability that the answer is yes. Absent when the provider
    /// declined the question.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub probability: Option<f64>,
    /// How the rules read it: `yes`, `no` or `unsettled`.
    pub answer: String,
    /// Whether this answer kept the advice from green.
    pub concern: bool,
}

/// The commit a hand-off stood at: the head of the pull request tracked on
/// its thread, as Maidan last read it from GitHub.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdvisedHead {
    /// Lowercase `owner/name`.
    pub repo: String,
    pub pull_number: i64,
    pub head_sha: String,
}

/// An answer to keep. Who asked is taken from the request, not from here.
#[derive(Debug, Clone, PartialEq)]
pub struct NewLandGateAdvice {
    pub workspace_id: WorkspaceId,
    pub thread_id: ThreadId,
    pub provider: String,
    pub model: String,
    pub land: LandColor,
    pub reasons: Vec<String>,
    pub answers: Vec<LandGateAdviceAnswer>,
    pub questions_sha256: String,
    pub packet_sha256: String,
    pub head: Option<AdvisedHead>,
    pub key_source: String,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub latency_ms: u64,
}

/// One answer a decision model gave about a hand-off, and what became of it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct LandGateAdviceRecord {
    /// Position in the workspace's history; increases with every answer.
    pub id: i64,
    pub thread_id: ThreadId,
    pub provider: String,
    /// The model as the provider named it in its answer.
    pub model: String,
    /// The advice the rules drew from the answers.
    pub land: LandColor,
    /// Why it was not green, as stable names.
    pub reasons: Vec<String>,
    pub answers: Vec<LandGateAdviceAnswer>,
    /// Digest of the questions as they were worded. Answers under different
    /// digests are answers to different questions.
    pub questions_sha256: String,
    /// Digest of the hand-off the model read. Two answers under one digest
    /// were given for the same bytes.
    pub packet_sha256: String,
    /// The pull request and commit the hand-off stood at. Absent when no pull
    /// request was tracked on the task.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pull_number: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head_sha: Option<String>,
    /// Whose key paid: `workspace` or `instance`.
    pub key_source: String,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub latency_ms: u64,
    /// The member who asked. Absent once that member is deleted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asked_by: Option<MemberId>,
    /// The delegate that asked for `asked_by`, when one did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asked_actor_id: Option<MemberId>,
    pub recorded_at: DateTime<Utc>,
    pub outcome: LandGateAdviceOutcome,
}

/// What became of the hand-off an answer was given for. Read from the records
/// each time, so it fills in as the change is reviewed, checked and merged.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct LandGateAdviceOutcome {
    /// What review said after the answer: `request_changes` when a reviewer
    /// sent it back, else `approve` once one approved it. When the verdict and
    /// the answer both name a commit, only a verdict on the same one counts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<ReviewDecision>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewed_at: Option<DateTime<Utc>>,
    /// The last land-gate verdict recorded after the answer and before the
    /// task was next sent back. A land-gate verdict names no commit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub land_gate: Option<LandGateStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub land_gate_at: Option<DateTime<Utc>>,
    /// How the checks on the same commit stood when Maidan last read them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ci: Option<CiStatus>,
    /// When the pull request merged, if this was the commit that merged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merged_at: Option<DateTime<Utc>>,
    /// When a revert of that merge landed. Looked for during the days after a
    /// merge that the change sweep watches.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reverted_at: Option<DateTime<Utc>>,
}
