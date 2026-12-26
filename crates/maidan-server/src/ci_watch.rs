//! CI on tracked pull requests.
//!
//! The change sweep reads each open tracked pull request once a tick
//! ([`crate::github::GithubGit::pull_snapshot`], one GraphQL query), and the
//! checks on its head come with that read. [`record_checks`] turns them into
//! the thread's CI record (`ci` on `GET /threads/{id}` and in the context
//! pack) and the notices it owes: `pr_opened`, `ci_failed` and
//! `checks_done`, each said once per head commit
//! ([`maidan_types::ci_notices`]).
//!
//! The same read says what else holds the pull request back
//! ([`gate`]): unresolved review threads (a review bot's count), a merge
//! state such as `BEHIND` or `DIRTY`, and checks the base branch requires
//! that never reported. A change in those, once two reads agree on it, is
//! said as `gate_blocked` with the reasons, or `gate_clear`.
//!
//! It also says where the pull request stands with the merge queue
//! ([`merge_queue`]): `ready_to_merge` (the label the queue takes work
//! from), `queued`, `dequeued` with GitHub's reason, or `landed` once its
//! merge is recorded. Entering and leaving the queue are said as
//! `merge_queued` and `merge_dequeued`; a landing is the change sweep's
//! `ThreadLanded`, as for any merge.
//!
//! The one extra GitHub read is a failing job's log, and only when a head
//! first fails: the record keeps its last 4 KB, so a worker sees why without
//! opening GitHub, and later ticks over the same failing head reuse it.

use maidan_types::{
    CiStatus, CiUnproven, MergeQueue, MergeQueueState, NewPullCi, WorkspaceId, FAILING_JOB_LIMIT,
    LOG_TAIL_BYTES, READY_LABEL, REVIEW_THREAD_LINK_LIMIT,
};

use crate::github::{
    GithubCheck, GithubCheckState, GithubGate, GithubGit, GithubPullSnapshot, HeadWorkflows,
};
use crate::state::AppState;

/// Where a head's checks stand.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CiSummary {
    pub status: CiStatus,
    /// The failed checks, by name, in GitHub's order, at most 20.
    pub failing_jobs: Vec<String>,
    /// Whether every check has finished. Nothing reported yet is not
    /// finished: the checks may not have started.
    pub finished: bool,
    /// The first failed check GitHub Actions ran: its job's log is the one
    /// the record keeps the end of.
    pub first_failing_job: Option<i64>,
}

/// The status contexts that are verdicts, not CI: `pre-review`, which a
/// review result posts, and any the operator names in a comma-separated
/// `raw` (`MAIDAN_CI_VERDICT_CONTEXTS`), trimmed, blanks dropped.
pub fn verdict_contexts(raw: Option<&str>) -> Vec<String> {
    let mut contexts: Vec<String> = crate::pre_review::REVIEW_STATUS_CONTEXTS
        .iter()
        .map(|c| (*c).to_string())
        .collect();
    for context in raw.unwrap_or_default().split(',').map(str::trim) {
        if !context.is_empty() && !contexts.iter().any(|c| c == context) {
            contexts.push(context.to_string());
        }
    }
    contexts
}

/// Whether `check` failed the head. A cancelled check that a newer run of
/// the same name replaced, one still running or passed, was superseded, not
/// failed: GitHub cancels a run when a newer one starts on the same head, and
/// the rollup lists both. Newer is the larger GitHub Actions job id, which
/// GitHub hands out in order; a run without one (another app's check) is
/// taken as newer, since it cannot be ordered. A cancel that came after the
/// last pass, or has nothing in its place, is a failure.
fn failed(check: &GithubCheck, checks: &[GithubCheck]) -> bool {
    match check.state {
        // A failure that a newer run of the same check replaced, one still
        // running or passed, is the old run's: a rerun on the same head (or a
        // run that failed only because its first job was cancelled) is
        // waited for, not reported. Only GitHub Actions jobs can be ordered,
        // so a failure with no job id on either side still fails.
        GithubCheckState::Failed => !checks.iter().any(|other| {
            other.name == check.name
                && matches!(
                    other.state,
                    GithubCheckState::Pending | GithubCheckState::Passed
                )
                && matches!(
                    (other.job_id, check.job_id),
                    (Some(newer), Some(failed)) if newer > failed
                )
        }),
        GithubCheckState::Cancelled => !checks.iter().any(|other| {
            other.name == check.name
                && matches!(
                    other.state,
                    GithubCheckState::Pending | GithubCheckState::Passed
                )
                && match (other.job_id, check.job_id) {
                    (Some(newer), Some(cancelled)) => newer > cancelled,
                    _ => true,
                }
        }),
        GithubCheckState::Pending | GithubCheckState::Passed => false,
    }
}

/// Summarize the checks on a head. Any failure makes it a failure at once,
/// whatever still runs, as GitHub's own rollup does; otherwise it is pending
/// until every check has finished.
pub fn summarize(checks: &[GithubCheck]) -> CiSummary {
    let mut failing_jobs: Vec<String> = Vec::new();
    let mut first_failing_job = None;
    for check in checks.iter().filter(|c| failed(c, checks)) {
        if first_failing_job.is_none() {
            first_failing_job = check.job_id;
        }
        if failing_jobs.len() < FAILING_JOB_LIMIT && !failing_jobs.contains(&check.name) {
            failing_jobs.push(check.name.clone());
        }
    }
    let running = checks.iter().any(|c| c.state == GithubCheckState::Pending);
    let finished = !checks.is_empty() && !running;
    let status = if !failing_jobs.is_empty() {
        CiStatus::Failure
    } else if finished {
        CiStatus::Success
    } else {
        CiStatus::Pending
    };
    CiSummary {
        status,
        failing_jobs,
        finished,
        first_failing_job,
    }
}

/// Why the checks passing would not show that the work passed. A commit status
/// is anyone's to post, a skipped job looked at nothing, and a workflow the
/// change edits says what the change made it say, so only a GitHub Actions job
/// that succeeded under the base branch's own workflows is proof.
pub fn unproven(checks: &[GithubCheck], workflows: HeadWorkflows) -> Option<CiUnproven> {
    if workflows == HeadWorkflows::Differ {
        Some(CiUnproven::WorkflowsDiffer)
    } else if !checks.iter().any(|c| c.succeeded && c.job_id.is_some()) {
        Some(CiUnproven::NoActionsJob)
    } else if workflows == HeadWorkflows::Unread {
        Some(CiUnproven::WorkflowsUnread)
    } else {
        None
    }
}

/// Merge states that hold a pull request back. `UNSTABLE` (a check that is
/// not required failed) and `UNKNOWN` (GitHub still computing) do not.
const BLOCKING_MERGE_STATES: &[&str] = &["BEHIND", "BLOCKED", "DIRTY", "DRAFT"];

/// What holds a pull request back, besides failing checks.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Gate {
    /// Required checks that never reported though every check that did has
    /// finished: one that is not coming without a push or a rerun.
    pub missing_checks: Vec<String>,
    /// Each reason in a sentence, sorted, so two reads compare equal when
    /// nothing changed.
    pub reasons: Vec<String>,
}

/// What holds a pull request back, from GitHub's gate and the checks on its
/// head.
pub fn gate(read: &GithubGate, checks: &[GithubCheck]) -> Gate {
    let mut reasons = Vec::new();
    let unresolved = read.unresolved_threads.len();
    if unresolved > 0 {
        reasons.push(format!(
            "{unresolved} unresolved review thread{}",
            if unresolved == 1 { "" } else { "s" }
        ));
    }
    if let Some(state) = read
        .merge_state
        .as_deref()
        .filter(|state| BLOCKING_MERGE_STATES.contains(state))
    {
        reasons.push(format!("merge state {state}"));
    }
    let settled = !checks.is_empty() && checks.iter().all(|c| c.state != GithubCheckState::Pending);
    let missing_checks: Vec<String> = if settled {
        read.required_checks
            .iter()
            .flatten()
            .filter(|required| !checks.iter().any(|c| &c.name == *required))
            .cloned()
            .collect()
    } else {
        Vec::new()
    };
    reasons.extend(
        missing_checks
            .iter()
            .map(|name| format!("required check `{name}` never reported")),
    );
    reasons.sort();
    Gate {
        missing_checks,
        reasons,
    }
}

/// Where an open pull request stands with the merge queue: in it, out of it
/// again (and why), or labelled for it; `None` when none of these.
pub fn merge_queue(read: &GithubGate, labels: &[String]) -> Option<MergeQueue> {
    if read.queued {
        return Some(MergeQueue {
            state: MergeQueueState::Queued,
            reason: None,
        });
    }
    if let Some(reason) = &read.dequeued {
        return Some(MergeQueue {
            state: MergeQueueState::Dequeued,
            reason: Some(reason.clone()),
        });
    }
    labels
        .iter()
        .any(|label| label == READY_LABEL)
        .then_some(MergeQueue {
            state: MergeQueueState::ReadyToMerge,
            reason: None,
        })
}

/// Record the checks an open pull request's snapshot carried, and post the
/// notices they owe its thread. Returns how many were posted. Best effort: a
/// failed write is logged and the next tick reads again.
pub async fn record_checks(
    state: &AppState,
    git: &dyn GithubGit,
    workspace_id: WorkspaceId,
    repo: &str,
    pull_number: i64,
    snapshot: &GithubPullSnapshot,
) -> usize {
    if matches!(
        snapshot.checks_unread,
        Some(crate::github::ChecksUnread::Denied { .. })
    ) {
        // GitHub refused every read of the checks (the rollup reads as no
        // checks at all), but the head still moved: record it, unreadable,
        // not pending, so a push dismisses the approvals given to the old
        // head and nobody waits on checks that can never be read.
        return post_read(
            state,
            unreadable_read(workspace_id, repo, pull_number, snapshot),
        )
        .await;
    }
    let Some(checks) = snapshot.checks.as_deref() else {
        return 0;
    };
    // A verdict a gate posts as a status is not CI: it stays in the gate's
    // read below, and out of the CI record and its `ci_failed`.
    let ci: Vec<GithubCheck> = checks
        .iter()
        .filter(|c| !state.ci_verdict_contexts.contains(&c.name))
        .cloned()
        .collect();
    let summary = summarize(&ci);
    let head = snapshot.brief.head_sha.to_ascii_lowercase();
    let log_tail = if summary.failing_jobs.is_empty() {
        None
    } else {
        failing_log_tail(state, git, workspace_id, repo, pull_number, &head, &summary).await
    };
    let read_gate = snapshot.gate.as_ref();
    let held = read_gate.map(|read| gate(read, checks));
    let unresolved = read_gate
        .map(|read| read.unresolved_threads.clone())
        .unwrap_or_default();
    let read = NewPullCi {
        workspace_id,
        repo: repo.to_string(),
        pull_number,
        head_sha: head,
        status: summary.status,
        failing_jobs: summary.failing_jobs,
        unproven: (summary.status == CiStatus::Success)
            .then(|| unproven(&ci, snapshot.workflows))
            .flatten(),
        log_tail,
        finished: summary.finished,
        merge_state: read_gate.and_then(|read| read.merge_state.clone()),
        unresolved_threads: unresolved.len() as i64,
        unresolved_thread_links: unresolved
            .into_iter()
            .take(REVIEW_THREAD_LINK_LIMIT)
            .collect(),
        missing_checks: held
            .as_ref()
            .map(|held| held.missing_checks.clone())
            .unwrap_or_default(),
        gate_reasons: held.map(|held| held.reasons),
        merge_queue: read_gate.and_then(|read| merge_queue(read, &snapshot.brief.labels)),
        head_ahead: snapshot.ahead.unwrap_or(false),
        reviews: read_gate
            .map(|read| read.reviews.clone())
            .unwrap_or_default(),
    };
    post_read(state, read).await
}

/// A read GitHub refused the checks of: the head and its merge state, with
/// the checks unreadable rather than pending or passing.
fn unreadable_read(
    workspace_id: WorkspaceId,
    repo: &str,
    pull_number: i64,
    snapshot: &GithubPullSnapshot,
) -> NewPullCi {
    let read_gate = snapshot.gate.as_ref();
    NewPullCi {
        workspace_id,
        repo: repo.to_string(),
        pull_number,
        head_sha: snapshot.brief.head_sha.to_ascii_lowercase(),
        status: CiStatus::Unreadable,
        failing_jobs: Vec::new(),
        unproven: None,
        log_tail: None,
        finished: false,
        merge_state: read_gate.and_then(|read| read.merge_state.clone()),
        unresolved_threads: 0,
        unresolved_thread_links: Vec::new(),
        missing_checks: Vec::new(),
        gate_reasons: None,
        merge_queue: read_gate.and_then(|read| merge_queue(read, &snapshot.brief.labels)),
        head_ahead: snapshot.ahead.unwrap_or(false),
        reviews: read_gate
            .map(|read| read.reviews.clone())
            .unwrap_or_default(),
    }
}

/// Record a read and post the notices it owes. Returns how many were posted.
async fn post_read(state: &AppState, read: NewPullCi) -> usize {
    let (repo, pull_number) = (read.repo.clone(), read.pull_number);
    let posted = match state.store.record_pull_ci_with_events(read).await {
        Ok((posted, dismissed)) => {
            for event in dismissed {
                crate::routes::publish_stored(state, event).await;
            }
            posted
        }
        Err(err) => {
            tracing::warn!(repo, pull_number, error = %err, "ci watch: checks not recorded");
            return 0;
        }
    };
    let count = posted.len();
    for notice in posted {
        crate::change_sweep::post_notice(state, notice).await;
    }
    count
}

/// The failing job's log tail for a failing head: the one already recorded
/// when this head was failing at the last read, else read now, once.
async fn failing_log_tail(
    state: &AppState,
    git: &dyn GithubGit,
    workspace_id: WorkspaceId,
    repo: &str,
    pull_number: i64,
    head: &str,
    summary: &CiSummary,
) -> Option<String> {
    let previous = match state
        .store
        .get_pull_ci(workspace_id, repo, pull_number)
        .await
    {
        Ok(previous) => previous,
        Err(err) => {
            tracing::warn!(repo, pull_number, error = %err, "ci watch: last read not loaded");
            None
        }
    };
    if let Some(previous) = previous.filter(|p| p.head_sha == head && !p.failing_jobs.is_empty()) {
        return previous.log_tail;
    }
    let job = summary.first_failing_job?;
    match git.job_log_tail(repo, job, LOG_TAIL_BYTES).await {
        Ok(tail) => Some(tail).filter(|tail| !tail.trim().is_empty()),
        Err(err) => {
            tracing::debug!(repo, pull_number, job, error = %err, "ci watch: job log not read");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(name: &str, state: GithubCheckState, job_id: Option<i64>) -> GithubCheck {
        GithubCheck {
            name: name.into(),
            state,
            succeeded: state == GithubCheckState::Passed,
            job_id,
        }
    }

    #[test]
    fn a_success_is_proof_only_from_a_job_the_base_branch_wrote() {
        let job = check("unit tests", GithubCheckState::Passed, Some(1));
        let status = check("ci/legacy", GithubCheckState::Passed, None);
        let skipped = GithubCheck {
            succeeded: false,
            ..job.clone()
        };
        let both = [status.clone(), job.clone()];
        assert_eq!(unproven(&both, HeadWorkflows::Same), None);
        assert_eq!(
            unproven(&both, HeadWorkflows::Differ),
            Some(CiUnproven::WorkflowsDiffer)
        );
        assert_eq!(
            unproven(&both, HeadWorkflows::Unread),
            Some(CiUnproven::WorkflowsUnread)
        );
        for nothing_ran in [vec![], vec![status], vec![skipped]] {
            assert_eq!(
                unproven(&nothing_ran, HeadWorkflows::Same),
                Some(CiUnproven::NoActionsJob),
                "{nothing_ran:?}"
            );
        }
    }

    fn github_gate(merge_state: &str, threads: usize, required: &[&str]) -> GithubGate {
        GithubGate {
            merge_state: Some(merge_state.into()),
            unresolved_threads: (0..threads)
                .map(|n| maidan_types::ReviewThreadLink {
                    url: format!("https://example.test/{n}"),
                    author: None,
                })
                .collect(),
            required_checks: Some(required.iter().map(|r| r.to_string()).collect()),
            queued: false,
            dequeued: None,
            reviews: Vec::new(),
        }
    }

    #[test]
    fn the_queue_outranks_a_dequeue_and_a_dequeue_outranks_the_label() {
        let ready = vec![READY_LABEL.to_string()];
        let mut read = github_gate("CLEAN", 0, &[]);
        assert_eq!(
            merge_queue(&read, &ready).map(|q| q.state),
            Some(MergeQueueState::ReadyToMerge)
        );
        assert_eq!(merge_queue(&read, &[]), None);
        read.dequeued = Some("MERGE_CONFLICT".into());
        assert_eq!(
            merge_queue(&read, &ready),
            Some(MergeQueue {
                state: MergeQueueState::Dequeued,
                reason: Some("MERGE_CONFLICT".into())
            })
        );
        read.queued = true;
        assert_eq!(
            merge_queue(&read, &ready).map(|q| q.state),
            Some(MergeQueueState::Queued)
        );
    }

    #[test]
    fn a_clean_pull_with_its_required_checks_in_is_not_held() {
        let checks = [check("lint", GithubCheckState::Passed, Some(1))];
        assert_eq!(
            gate(&github_gate("CLEAN", 0, &["lint"]), &checks),
            Gate::default()
        );
        assert_eq!(
            gate(&github_gate("UNSTABLE", 0, &[]), &checks),
            Gate::default(),
            "a failing check that is not required holds nothing"
        );
    }

    #[test]
    fn threads_merge_state_and_a_missing_required_check_each_hold_it() {
        let checks = [check("lint", GithubCheckState::Passed, Some(1))];
        let held = gate(&github_gate("BEHIND", 2, &["lint", "e2e"]), &checks);
        assert_eq!(held.missing_checks, vec!["e2e".to_string()]);
        assert_eq!(
            held.reasons,
            vec![
                "2 unresolved review threads".to_string(),
                "merge state BEHIND".to_string(),
                "required check `e2e` never reported".to_string(),
            ]
        );
        let running = [
            check("lint", GithubCheckState::Passed, Some(1)),
            check("unit", GithubCheckState::Pending, Some(2)),
        ];
        assert!(
            gate(&github_gate("CLEAN", 0, &["e2e"]), &running)
                .missing_checks
                .is_empty(),
            "a required check may still report while others run"
        );
    }

    #[test]
    fn nothing_reported_yet_is_pending_and_not_finished() {
        let summary = summarize(&[]);
        assert_eq!(summary.status, CiStatus::Pending);
        assert!(!summary.finished);
    }

    #[test]
    fn a_failure_counts_at_once_while_other_checks_still_run() {
        let summary = summarize(&[
            check("lint", GithubCheckState::Passed, Some(1)),
            check("ci/status", GithubCheckState::Failed, None),
            check("unit tests", GithubCheckState::Failed, Some(3)),
            check("smoke", GithubCheckState::Pending, Some(4)),
        ]);
        assert_eq!(summary.status, CiStatus::Failure);
        assert_eq!(summary.failing_jobs, vec!["ci/status", "unit tests"]);
        assert!(!summary.finished);
        assert_eq!(
            summary.first_failing_job,
            Some(3),
            "the first failure is a status, which has no log to read"
        );
    }

    #[test]
    fn every_check_passed_is_a_finished_success() {
        let summary = summarize(&[
            check("lint", GithubCheckState::Passed, Some(1)),
            check("unit tests", GithubCheckState::Passed, Some(2)),
        ]);
        assert_eq!(summary.status, CiStatus::Success);
        assert!(summary.finished);
        assert!(summary.failing_jobs.is_empty());
    }

    #[test]
    fn a_cancel_superseded_by_a_newer_run_of_the_same_check_is_not_a_failure() {
        // Marking the pull request ready started new runs and GitHub
        // cancelled the old ones; the rollup lists both.
        let checks = [
            check("Early Checks", GithubCheckState::Cancelled, Some(1)),
            check("All Tests Pass", GithubCheckState::Cancelled, Some(2)),
            check("Early Checks", GithubCheckState::Passed, Some(3)),
            check("All Tests Pass", GithubCheckState::Pending, Some(4)),
        ];
        let summary = summarize(&checks);
        assert_eq!(summary.status, CiStatus::Pending);
        assert!(summary.failing_jobs.is_empty());
        assert_eq!(summary.first_failing_job, None);
    }

    #[test]
    fn a_cancel_with_nothing_in_its_place_is_still_a_failure() {
        let checks = [
            check("lint", GithubCheckState::Passed, Some(1)),
            check("unit tests", GithubCheckState::Cancelled, Some(2)),
        ];
        let summary = summarize(&checks);
        assert_eq!(summary.status, CiStatus::Failure);
        assert_eq!(summary.failing_jobs, vec!["unit tests".to_string()]);
        assert_eq!(summary.first_failing_job, Some(2));
        // Two cancels of one name, and nothing else under it, fail too.
        let twice = [
            check("unit tests", GithubCheckState::Cancelled, Some(2)),
            check("unit tests", GithubCheckState::Cancelled, Some(5)),
        ];
        assert_eq!(summarize(&twice).status, CiStatus::Failure);
        // A rerun cancelled after the check had passed is the newest run of
        // its name, and it fails the head.
        let after_a_pass = [
            check("unit tests", GithubCheckState::Passed, Some(2)),
            check("unit tests", GithubCheckState::Cancelled, Some(7)),
        ];
        assert_eq!(summarize(&after_a_pass).status, CiStatus::Failure);
    }

    #[test]
    fn verdict_contexts_always_hold_pre_review_and_add_what_the_operator_names() {
        assert_eq!(verdict_contexts(None), vec!["pre-review".to_string()]);
        assert_eq!(
            verdict_contexts(Some(" review-lane, stamp,,pre-review ,security")),
            vec!["pre-review", "review-lane", "stamp", "security"]
        );
    }

    #[test]
    fn a_failure_a_newer_run_of_the_same_check_replaced_waits_for_that_run() {
        // The first run's change detection was cancelled and every job after
        // it failed; a fresh run of the workflow on the same head is going.
        let checks = [
            check("Change Detection", GithubCheckState::Cancelled, Some(10)),
            check("unit tests", GithubCheckState::Failed, Some(11)),
            check("lint", GithubCheckState::Failed, Some(12)),
            check("Change Detection", GithubCheckState::Passed, Some(20)),
            check("unit tests", GithubCheckState::Pending, Some(21)),
            check("lint", GithubCheckState::Pending, Some(22)),
        ];
        let summary = summarize(&checks);
        assert_eq!(summary.status, CiStatus::Pending);
        assert!(summary.failing_jobs.is_empty());

        // The newer run failing is a failure.
        let rerun_failed = [
            check("unit tests", GithubCheckState::Failed, Some(11)),
            check("unit tests", GithubCheckState::Failed, Some(21)),
        ];
        assert_eq!(summarize(&rerun_failed).status, CiStatus::Failure);
        // A failure newer than the pass beside it still fails.
        let failed_after_a_pass = [
            check("unit tests", GithubCheckState::Passed, Some(11)),
            check("unit tests", GithubCheckState::Failed, Some(21)),
        ];
        assert_eq!(summarize(&failed_after_a_pass).status, CiStatus::Failure);
        // A failure that cannot be ordered (no job id) still fails.
        let unordered = [
            check("ci/status", GithubCheckState::Failed, None),
            check("ci/status", GithubCheckState::Pending, Some(30)),
        ];
        assert_eq!(summarize(&unordered).status, CiStatus::Failure);
    }
}
