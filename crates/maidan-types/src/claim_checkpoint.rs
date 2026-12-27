//! What a claim holder leaves for whoever holds the task next (Next 53).
//!
//! A lease that lapses used to lose everything the worker had not posted: the
//! next one read the thread, found nothing, and began again. A checkpoint is
//! the holder's short, typed note of where the work stands. It is written
//! under the fence of the live claim, each one replaces the last, and it
//! outlives the claim, so the next claim answer carries it.
//!
//! It is the last holder's own words. Nothing checked them, no gate reads
//! them, and they are no part of a review's evidence.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::MemberId;

/// The longest `done`, `remaining` or `next_step`, in characters. A checkpoint
/// rides on every read of the thread, so it is a note and not a transcript.
pub const CHECKPOINT_TEXT_MAX_CHARS: usize = 1000;

/// The longest branch name, in bytes: what a ref's file name can hold.
pub const CHECKPOINT_BRANCH_MAX_BYTES: usize = 200;

/// Said beside every checkpoint, because the next worker is a model that will
/// otherwise read "all tests pass" as a fact.
pub const CHECKPOINT_PROVENANCE: &str =
    "The words of the member that wrote it, not evidence: nothing has checked them.";

/// Where the work on a task stands, as its last writer left it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct ClaimCheckpoint {
    /// What is finished.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub done: Option<String>,
    /// What is still to do.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remaining: Option<String>,
    /// The first thing to do next.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_step: Option<String>,
    /// The branch the work so far is pushed to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// The last commit pushed, as a full SHA.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head_sha: Option<String>,
    pub written_by: MemberId,
    pub written_at: DateTime<Utc>,
    /// Whether the claim it was written under is the one that holds the task
    /// now. `false` means an earlier claim left it.
    pub current_claim: bool,
    /// How far to trust it, always [`CHECKPOINT_PROVENANCE`].
    pub provenance: String,
}

/// A checkpoint as a holder sends it. At least one field says something.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct NewClaimCheckpoint {
    #[serde(default)]
    pub done: Option<String>,
    #[serde(default)]
    pub remaining: Option<String>,
    #[serde(default)]
    pub next_step: Option<String>,
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub head_sha: Option<String>,
}

impl NewClaimCheckpoint {
    /// The checkpoint to store, trimmed, or why it is refused. REST and MCP
    /// both call this, so the two surfaces cannot drift.
    pub fn checked(self) -> Result<Self, String> {
        let checked = Self {
            done: text("done", self.done)?,
            remaining: text("remaining", self.remaining)?,
            next_step: text("next_step", self.next_step)?,
            branch: branch(self.branch)?,
            head_sha: head_sha(self.head_sha)?,
        };
        if checked == Self::default() {
            return Err(
                "a checkpoint says something: give at least one of done, remaining, next_step, branch and head_sha"
                    .into(),
            );
        }
        Ok(checked)
    }
}

fn given(value: Option<String>) -> Option<String> {
    value
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

fn text(field: &str, value: Option<String>) -> Result<Option<String>, String> {
    let value = given(value);
    if let Some(value) = &value {
        let chars = value.chars().count();
        if chars > CHECKPOINT_TEXT_MAX_CHARS {
            return Err(format!(
                "{field} must be at most {CHECKPOINT_TEXT_MAX_CHARS} characters (it is {chars})"
            ));
        }
        // Postgres refuses a NUL in text, SQLite keeps it.
        if value.contains('\0') {
            return Err(format!("{field} must not contain a NUL character"));
        }
    }
    Ok(value)
}

/// The next worker passes this name to `git`, often through a shell. So it is
/// held to letters, digits and `._/-`: no option, no path out of the
/// repository, nothing a shell reads.
fn branch(value: Option<String>) -> Result<Option<String>, String> {
    let Some(name) = given(value) else {
        return Ok(None);
    };
    let plain = name.len() <= CHECKPOINT_BRANCH_MAX_BYTES
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'/' | b'-'));
    let ref_name = !name.contains("..")
        && name
            .split('/')
            .all(|part| !part.is_empty() && !part.starts_with(['-', '.']) && !part.ends_with('.'))
        && !name.split('/').any(|part| part.ends_with(".lock"));
    if !(plain && ref_name) {
        return Err(format!(
            "branch must be a plain branch name of at most {CHECKPOINT_BRANCH_MAX_BYTES} characters: letters, digits, `.`, `_`, `/` and `-`, no `..`, and no part that is empty or starts with `-` or `.`"
        ));
    }
    Ok(Some(name))
}

fn head_sha(value: Option<String>) -> Result<Option<String>, String> {
    let Some(sha) = given(value) else {
        return Ok(None);
    };
    if !crate::egress::is_git_sha(&sha) {
        return Err("head_sha must be a full 40- or 64-hex-character commit SHA".into());
    }
    Ok(Some(sha.to_ascii_lowercase()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_branch(name: &str) -> Result<NewClaimCheckpoint, String> {
        NewClaimCheckpoint {
            branch: Some(name.into()),
            ..Default::default()
        }
        .checked()
    }

    #[test]
    fn a_checkpoint_is_trimmed_and_says_something() {
        let sha = "ABCDEF0123456789ABCDEF0123456789ABCDEF01";
        let checked = NewClaimCheckpoint {
            done: Some("  the parser  ".into()),
            remaining: Some(" \n ".into()),
            head_sha: Some(sha.into()),
            ..Default::default()
        }
        .checked()
        .unwrap();
        assert_eq!(checked.done.as_deref(), Some("the parser"));
        assert_eq!(checked.remaining, None);
        assert_eq!(checked.head_sha, Some(sha.to_ascii_lowercase()));

        let blank = NewClaimCheckpoint {
            done: Some("  ".into()),
            ..Default::default()
        };
        assert!(blank.checked().is_err());
        assert!(NewClaimCheckpoint::default().checked().is_err());
    }

    #[test]
    fn text_is_held_to_its_limit_in_characters() {
        let of = |text: String| {
            NewClaimCheckpoint {
                next_step: Some(text),
                ..Default::default()
            }
            .checked()
        };
        assert!(of("é".repeat(CHECKPOINT_TEXT_MAX_CHARS)).is_ok());
        let refused = of("é".repeat(CHECKPOINT_TEXT_MAX_CHARS + 1)).unwrap_err();
        assert!(refused.starts_with("next_step"), "{refused}");
        assert!(of("a\0b".into()).is_err());
    }

    #[test]
    fn a_branch_is_a_name_git_and_a_shell_both_read_as_one_word() {
        for name in ["main", "feat/claim-checkpoint", "agent/42_fix.v2", "a-b"] {
            assert_eq!(
                with_branch(name).unwrap().branch.as_deref(),
                Some(name),
                "{name}"
            );
        }
        for name in [
            "--upload-pack=touch",
            "feat/-x",
            "../../etc",
            "a..b",
            "a//b",
            "/a",
            "a/",
            ".git",
            "a/.b",
            "a.",
            "a.lock",
            "a.lock/b",
            "a b",
            "a;b",
            "$(id)",
            "a`id`",
            "a\nb",
            "refs@{1}",
            "a:b",
            "é",
        ] {
            assert!(with_branch(name).is_err(), "{name}");
        }
        assert!(with_branch(&"a".repeat(CHECKPOINT_BRANCH_MAX_BYTES)).is_ok());
        assert!(with_branch(&"a".repeat(CHECKPOINT_BRANCH_MAX_BYTES + 1)).is_err());
    }

    #[test]
    fn a_head_is_a_whole_commit_sha() {
        for sha in ["abc123", "main", &"g".repeat(40), &"a".repeat(41)] {
            let refused = NewClaimCheckpoint {
                head_sha: Some(sha.into()),
                ..Default::default()
            };
            assert!(refused.checked().is_err(), "{sha}");
        }
    }
}
