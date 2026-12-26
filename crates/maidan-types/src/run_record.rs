//! A run record (Next 63): what an agent did between its claim and its
//! result, as a transcript kept beside the claim. Only a workspace that turned
//! it on keeps any, and the runner removes secrets before it sends one.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::{ClaimEnd, MemberId};

/// The longest transcript kept. A runner cuts the middle out of a longer one.
pub const MAX_RUN_RECORD_BYTES: usize = 1024 * 1024;

/// How many of a thread's runs one read answers with, newest first.
pub const MAX_THREAD_RUNS: i64 = 100;

/// Whether a workspace keeps run records, read and set by
/// `/workspaces/{id}/run-records`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(deny_unknown_fields)]
pub struct WorkspaceRunRecords {
    pub enabled: bool,
}

/// The transcript kept for one claim. `GET /artifacts/{sha256}` answers it to
/// whoever may read the thread.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct RunRecord {
    pub sha256: String,
    pub size_bytes: i64,
    pub recorded_at: DateTime<Utc>,
}

/// One claim of a thread, from when it was taken to how it ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct ThreadRun {
    pub member_id: MemberId,
    pub claimed_at: DateTime<Utc>,
    /// When the holder said it had started. Absent when it never did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acknowledged_at: Option<DateTime<Utc>>,
    /// Absent while the claim is still held.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_as: Option<ClaimEnd>,
    /// The transcript, when the holder left one and it was not erased since.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub record: Option<RunRecord>,
}

/// Check a transcript before anything is stored: it has to say something, fit,
/// and not carry `token`, the bearer it was sent with. A runner that removes
/// secrets never trips the last one, so one that does is not removing them.
pub fn check_transcript(transcript: &str, token: Option<&str>) -> Result<(), String> {
    if transcript.trim().is_empty() {
        return Err("transcript is empty".into());
    }
    if transcript.len() > MAX_RUN_RECORD_BYTES {
        return Err(format!(
            "transcript is over {MAX_RUN_RECORD_BYTES} bytes; cut the middle out of it"
        ));
    }
    if token.is_some_and(|token| !token.is_empty() && transcript.contains(token)) {
        return Err(
            "transcript holds the token it was sent with; remove secrets before sending it".into(),
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_transcript_says_something_fits_and_holds_no_token() {
        let token = Some("mdn_0123456789");
        assert!(check_transcript("ran the tests", token).is_ok());
        assert!(check_transcript("ran the tests", None).is_ok());
        assert!(check_transcript("ran the tests", Some("")).is_ok());
        assert!(check_transcript(" \n", token).is_err());
        assert!(check_transcript("curl -H 'Bearer mdn_0123456789'", token).is_err());
        let full = "x".repeat(MAX_RUN_RECORD_BYTES);
        assert!(check_transcript(&full, token).is_ok());
        assert!(check_transcript(&format!("{full}x"), token).is_err());
    }
}
