//! The checks on a delivered commit, as evidence.
//!
//! A worker can say its tests passed. The checks on the commit it delivered
//! are something else: Maidan's own change sweep read them from GitHub, for
//! that commit, and no member can write the reading. So it goes into the
//! evidence a review is handed ([`crate::EvidenceManifest`]), and a passing
//! one counts as checked by someone independent of the work, unless the work
//! could have made the checks pass by itself ([`CiUnproven`]).

use serde::{Deserialize, Serialize};

use crate::pull_ci::CiStatus;

/// Why passing checks do not show that the work passed: the work itself may
/// have decided what they say.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub enum CiUnproven {
    /// The workflows on the commit are not the base branch's: the change
    /// edits what checks it, or is behind a base that has edited it since.
    WorkflowsDiffer,
    /// No GitHub Actions job passed on the commit. Anyone who can push can
    /// post a commit status that says success.
    NoActionsJob,
    /// Maidan could not read the workflows on both sides, so whether the
    /// change edits them is not known.
    WorkflowsUnread,
}

impl CiUnproven {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::WorkflowsDiffer => "workflows_differ",
            Self::NoActionsJob => "no_actions_job",
            Self::WorkflowsUnread => "workflows_unread",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "workflows_differ" => Some(Self::WorkflowsDiffer),
            "no_actions_job" => Some(Self::NoActionsJob),
            "workflows_unread" => Some(Self::WorkflowsUnread),
            _ => None,
        }
    }
}

/// How the checks stood on an open pull request a task delivers, as Maidan
/// last read them from GitHub. The commit is part of it: a reading is about no
/// other. A pull request the thread only watches is not one it delivers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct CiEvidence {
    /// Lowercase `owner/name`.
    pub repo: String,
    pub pull_number: i64,
    /// The commit the checks ran on.
    pub head_sha: String,
    pub status: CiStatus,
    /// The checks that failed, at most 20.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failing_jobs: Vec<String>,
    /// Why a success is not proof; absent when it is, and when the checks did
    /// not pass.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unproven: Option<CiUnproven>,
}

impl CiEvidence {
    /// Whether these checks ended in a way `shown`, the reading of the same
    /// pull request a review was handed, does not say: on another commit, the
    /// other way, or with what kept a success from being proof gone. A success
    /// that stops being proof does not count, since a base branch that edits
    /// its workflows would otherwise reopen the evidence of every change in
    /// review.
    fn ended_unlike(&self, shown: Option<&CiEvidence>) -> bool {
        matches!(self.status, CiStatus::Success | CiStatus::Failure)
            && shown.is_none_or(|shown| {
                (&self.head_sha, self.status) != (&shown.head_sha, shown.status)
                    || (shown.unproven.is_some() && self.unproven.is_none())
            })
    }
}

/// How the checks stand on everything a task delivers, taken together.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeliveredCi {
    /// Nothing open is tracked, or GitHub refused Maidan the checks.
    Unknown,
    /// A check failed on one of them.
    Failed,
    /// None failed, and one is still running.
    Running,
    /// All passed, and nothing the work could have done made them.
    Verified,
    /// All passed, and at least one is not proof, for the reason given.
    Unproven(CiUnproven),
}

impl DeliveredCi {
    pub fn of(checks: &[CiEvidence]) -> Self {
        let any = |status| checks.iter().any(|ci| ci.status == status);
        if any(CiStatus::Failure) {
            Self::Failed
        } else if any(CiStatus::Pending) {
            Self::Running
        } else if checks.is_empty() || any(CiStatus::Unreadable) {
            Self::Unknown
        } else {
            checks
                .iter()
                .find_map(|ci| ci.unproven)
                .map_or(Self::Verified, Self::Unproven)
        }
    }
}

/// Whether `now` ends what a review handed `shown` was left waiting for: a
/// check failed, or all of them passed, and `shown` does not say so.
pub fn checks_ended_since(now: &[CiEvidence], shown: &[CiEvidence]) -> bool {
    matches!(
        DeliveredCi::of(now),
        DeliveredCi::Failed | DeliveredCi::Verified | DeliveredCi::Unproven(_)
    ) && now.iter().any(|ci| {
        ci.ended_unlike(
            shown
                .iter()
                .find(|s| (&s.repo, s.pull_number) == (&ci.repo, ci.pull_number)),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ci(status: CiStatus) -> CiEvidence {
        CiEvidence {
            repo: "acme/app".into(),
            pull_number: 7,
            head_sha: "a".repeat(40),
            status,
            failing_jobs: Vec::new(),
            unproven: None,
        }
    }

    #[test]
    fn every_reason_round_trips() {
        for reason in [
            CiUnproven::WorkflowsDiffer,
            CiUnproven::NoActionsJob,
            CiUnproven::WorkflowsUnread,
        ] {
            assert_eq!(CiUnproven::parse(reason.as_str()), Some(reason));
            let wire = serde_json::to_value(reason).unwrap_or_default();
            assert_eq!(wire.as_str(), Some(reason.as_str()));
        }
        assert_eq!(CiUnproven::parse("trusted"), None);
    }

    #[test]
    fn only_a_success_the_work_could_not_have_made_is_verified() {
        let one = |status| DeliveredCi::of(&[ci(status)]);
        assert_eq!(one(CiStatus::Success), DeliveredCi::Verified);
        assert_eq!(one(CiStatus::Pending), DeliveredCi::Running);
        assert_eq!(one(CiStatus::Failure), DeliveredCi::Failed);
        assert_eq!(one(CiStatus::Unreadable), DeliveredCi::Unknown);
        assert_eq!(DeliveredCi::of(&[]), DeliveredCi::Unknown);
        let mut edited = ci(CiStatus::Success);
        edited.unproven = Some(CiUnproven::WorkflowsDiffer);
        assert_eq!(
            DeliveredCi::of(&[edited]),
            DeliveredCi::Unproven(CiUnproven::WorkflowsDiffer)
        );
    }

    #[test]
    fn two_pull_requests_are_as_good_as_the_worse_one() {
        let other = |status| CiEvidence {
            repo: "acme/web".into(),
            ..ci(status)
        };
        let both = |a, b| DeliveredCi::of(&[ci(a), other(b)]);
        use CiStatus::{Failure, Pending, Success, Unreadable};
        assert_eq!(both(Success, Success), DeliveredCi::Verified);
        assert_eq!(both(Success, Pending), DeliveredCi::Running);
        assert_eq!(both(Pending, Failure), DeliveredCi::Failed);
        assert_eq!(both(Success, Unreadable), DeliveredCi::Unknown);
        let mut doubted = other(Success);
        doubted.unproven = Some(CiUnproven::NoActionsJob);
        assert_eq!(
            DeliveredCi::of(&[ci(Success), doubted]),
            DeliveredCi::Unproven(CiUnproven::NoActionsJob)
        );

        let waiting = [ci(Success), other(Pending)];
        assert!(!checks_ended_since(&waiting, &[]), "one still runs");
        assert!(checks_ended_since(&[ci(Success), other(Success)], &waiting));
        assert!(checks_ended_since(&[ci(Failure), other(Pending)], &waiting));
    }

    #[test]
    fn a_finished_reading_ends_a_review_that_was_not_shown_it_once() {
        let since = |now: &CiEvidence, shown: Option<&CiEvidence>| {
            checks_ended_since(
                std::slice::from_ref(now),
                shown.map_or(&[], std::slice::from_ref),
            )
        };
        let pending = ci(CiStatus::Pending);
        let passed = ci(CiStatus::Success);
        let failed = ci(CiStatus::Failure);
        assert!(since(&passed, None));
        assert!(since(&passed, Some(&pending)));
        assert!(since(&failed, Some(&passed)));
        assert!(!since(&passed, Some(&passed)), "said already");
        for unfinished in [pending.clone(), ci(CiStatus::Unreadable)] {
            assert!(!since(&unfinished, None));
            assert!(!since(&unfinished, Some(&passed)));
        }
        let mut pushed = passed.clone();
        pushed.head_sha = "b".repeat(40);
        assert!(since(&pushed, Some(&passed)), "another commit");
    }

    #[test]
    fn more_failing_jobs_and_a_base_that_edits_its_workflows_end_nothing_new() {
        let mut one = ci(CiStatus::Failure);
        one.failing_jobs = vec!["lint".into()];
        let mut two = one.clone();
        two.failing_jobs.push("test".into());
        assert!(!checks_ended_since(&[two], &[one]));

        let proof = ci(CiStatus::Success);
        let mut doubted = proof.clone();
        doubted.unproven = Some(CiUnproven::WorkflowsDiffer);
        assert!(!checks_ended_since(
            std::slice::from_ref(&doubted),
            std::slice::from_ref(&proof)
        ));
        assert!(
            checks_ended_since(&[proof], &[doubted]),
            "the doubt is gone"
        );
    }
}
