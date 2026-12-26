//! What review sent back, and what review cost, charged to the model and
//! effort that wrote the work.
//!
//! A verdict, and a review task's spend, belong to the claim on the work that
//! was last taken when the review happened. What a claim is charged with goes
//! to a model and effort only when its usage reports name exactly one, the
//! rule [`TaskClassRouting`](crate::TaskClassRouting) follows. Everything else
//! is listed with the reason, so the groups and the list add up to everything
//! the window holds. Nothing here names a member: this compares models on
//! kinds of work, not agents.
//!
//! The unit is a **round**: work handed over once for review, however many
//! verdicts read it. A send-back ends a round, and a claim held through one
//! has another.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{ClaimLeaseId, FootprintItem, FootprintKind, MemberId, ThreadId, WorkspaceId};

/// The verdicts recorded and review usage accepted in `[since, until)`, each
/// bound optional.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReworkQuery {
    pub workspace_id: WorkspaceId,
    /// Who is asking: a task they may not read is counted and not named.
    pub reader: MemberId,
    pub since: Option<DateTime<Utc>>,
    pub until: Option<DateTime<Utc>>,
}

impl ReworkQuery {
    /// Verdicts, and review claims, one read takes: the newest.
    pub const MAX_ROWS: i64 = 5_000;

    pub fn validate(&self) -> Result<(), String> {
        if let (Some(since), Some(until)) = (self.since, self.until)
            && since >= until
        {
            return Err("since must be before until".into());
        }
        Ok(())
    }
}

/// One approval or send-back, and the claim whose work it read. A
/// `request_changes` that did not send the task back counts for nothing, as it
/// did when it was given.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VerdictRow {
    pub thread_id: ThreadId,
    pub author_claim: Option<ClaimLeaseId>,
    pub sent_back: bool,
}

/// What one claim on a review task spent, and the claim whose work it read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReviewSpendRow {
    pub review_thread_id: ThreadId,
    /// The task the review was opened under.
    pub change: Option<ThreadId>,
    pub author_claim: Option<ClaimLeaseId>,
    pub usd_micros: i64,
}

/// One claim's reports on one model and effort.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimSpendRow {
    pub claim: ClaimLeaseId,
    pub model: String,
    pub effort: Option<String>,
    pub usd_micros: i64,
}

/// What a reviewed task is, and where its work is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewedTask {
    pub thread_id: ThreadId,
    pub readable: bool,
    pub kind: String,
    pub repo: Option<String>,
    pub footprint: Vec<FootprintItem>,
}

/// Everything the store reads for one report.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReworkRows {
    /// Newest first.
    pub verdicts: Vec<VerdictRow>,
    pub reviews: Vec<ReviewSpendRow>,
    pub claims: Vec<ClaimSpendRow>,
    pub tasks: Vec<ReviewedTask>,
    /// The window holds more than [`ReworkQuery::MAX_ROWS`] of either.
    pub truncated: bool,
}

/// Why a round cannot be charged to a model and effort.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum UnattributedReason {
    /// Nobody held a claim on the task before the review.
    NoClaim,
    /// The claim reported no usage, so nothing names its model.
    NoUsage,
    /// The claim's reports name more than one model or effort.
    SeveralModels,
    /// A review task that was not opened under the task it reviews.
    NoChange,
}

/// The rounds one model and effort wrote, for one kind of task in one area.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct ReworkGroup {
    /// The task's kind (`change`, `design`, ...).
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    /// The directory, at most two deep, that holds every path in the task's
    /// footprint, or the one crate it names. `.` is the repository's root, or
    /// more than one area. Absent when the footprint names no place.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub area: Option<String>,
    pub model: String,
    /// Absent when the reports did not name an effort.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// Times work was handed over and a review read it.
    pub rounds: i64,
    /// Rounds a verdict sent back.
    pub sent_back: i64,
    /// What reviewing those rounds cost.
    pub review_usd_micros: i64,
    /// What the claims that wrote those rounds spent.
    pub written_usd_micros: i64,
}

/// Reviews of one task that no model and effort can be charged with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct UnattributedRework {
    /// The reviewed task; for `no_change`, the review task itself. Absent when
    /// the caller may not read it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<ThreadId>,
    pub reason: UnattributedReason,
    pub rounds: i64,
    pub sent_back: i64,
    pub review_usd_micros: i64,
}

/// Rework in a workspace, by kind of task, area, model and effort.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct Rework {
    pub workspace_id: WorkspaceId,
    pub since: Option<DateTime<Utc>>,
    pub until: Option<DateTime<Utc>>,
    /// The window holds more than was read, and the oldest are left out.
    pub truncated: bool,
    /// Most rounds sent back first, then most spent on review.
    pub groups: Vec<ReworkGroup>,
    /// What `groups` leaves out, in the same order.
    pub unattributed: Vec<UnattributedRework>,
}

/// A model, and the effort it ran at if its reports said.
type Author<'a> = (&'a str, Option<&'a str>);

/// What one claim's work is charged with.
#[derive(Default)]
struct Charged {
    sent_back: i64,
    /// Its latest verdict is an approval, so a round follows the last
    /// send-back.
    approved: Option<bool>,
    review_usd: i64,
}

impl Charged {
    /// A review task's spend with no verdict yet is still a round.
    fn rounds(&self) -> i64 {
        (self.sent_back + i64::from(self.approved == Some(true))).max(1)
    }
}

fn add(sum: i64, more: i64) -> Result<i64, String> {
    sum.checked_add(more)
        .ok_or_else(|| "usd total overflow".to_string())
}

impl Rework {
    /// Fold what the store read.
    pub fn from_rows(query: ReworkQuery, rows: &ReworkRows) -> Result<Self, String> {
        // By task and the claim that was read, or none.
        let mut read: BTreeMap<(Uuid, Option<Uuid>), Charged> = BTreeMap::new();
        let mut unattributed: BTreeMap<(Uuid, UnattributedReason), UnattributedRework> =
            BTreeMap::new();
        for verdict in &rows.verdicts {
            let charged = read
                .entry((verdict.thread_id.0, verdict.author_claim.map(|c| c.0)))
                .or_default();
            charged.approved.get_or_insert(!verdict.sent_back);
            charged.sent_back += i64::from(verdict.sent_back);
        }
        for review in &rows.reviews {
            let Some(change) = review.change else {
                let entry = unattributed
                    .entry((review.review_thread_id.0, UnattributedReason::NoChange))
                    .or_insert_with(|| {
                        UnattributedRework::none(
                            review.review_thread_id.0,
                            UnattributedReason::NoChange,
                        )
                    });
                entry.rounds += 1;
                entry.review_usd_micros = add(entry.review_usd_micros, review.usd_micros)?;
                continue;
            };
            let charged = read
                .entry((change.0, review.author_claim.map(|c| c.0)))
                .or_default();
            charged.review_usd = add(charged.review_usd, review.usd_micros)?;
        }

        // The models and efforts each claim's reports name.
        let mut written: BTreeMap<Uuid, (BTreeSet<Author<'_>>, i64)> = BTreeMap::new();
        for claim in &rows.claims {
            let (by, usd) = written.entry(claim.claim.0).or_default();
            by.insert((claim.model.as_str(), claim.effort.as_deref()));
            *usd = add(*usd, claim.usd_micros)?;
        }
        let tasks: BTreeMap<Uuid, &ReviewedTask> =
            rows.tasks.iter().map(|t| (t.thread_id.0, t)).collect();

        let mut groups: BTreeMap<_, ReworkGroup> = BTreeMap::new();
        for ((thread_id, claim), charged) in read {
            let author = match claim.map(|claim| written.get(&claim)) {
                None => Err(UnattributedReason::NoClaim),
                Some(None) => Err(UnattributedReason::NoUsage),
                Some(Some((by, usd))) => match by.iter().next() {
                    Some(one) if by.len() == 1 => Ok((*one, *usd)),
                    _ => Err(UnattributedReason::SeveralModels),
                },
            };
            match author {
                Ok(((model, effort), usd)) => {
                    let task = tasks.get(&thread_id);
                    let kind = task.map_or("change", |t| t.kind.as_str());
                    let repo = task.and_then(|t| t.repo.clone());
                    let area = task.and_then(|t| area(&t.footprint));
                    let group = groups
                        .entry((kind, repo.clone(), area.clone(), model, effort))
                        .or_insert_with(|| ReworkGroup {
                            kind: kind.to_owned(),
                            repo,
                            area,
                            model: model.to_owned(),
                            effort: effort.map(str::to_owned),
                            rounds: 0,
                            sent_back: 0,
                            review_usd_micros: 0,
                            written_usd_micros: 0,
                        });
                    group.rounds += charged.rounds();
                    group.sent_back += charged.sent_back;
                    group.review_usd_micros = add(group.review_usd_micros, charged.review_usd)?;
                    group.written_usd_micros = add(group.written_usd_micros, usd)?;
                }
                Err(reason) => {
                    let entry = unattributed
                        .entry((thread_id, reason))
                        .or_insert_with(|| UnattributedRework::none(thread_id, reason));
                    entry.rounds += charged.rounds();
                    entry.sent_back += charged.sent_back;
                    entry.review_usd_micros = add(entry.review_usd_micros, charged.review_usd)?;
                }
            }
        }

        // Stable sorts over ordered maps, so ties keep one order.
        let mut groups: Vec<ReworkGroup> = groups.into_values().collect();
        groups.sort_by_key(|g| std::cmp::Reverse((g.sent_back, g.review_usd_micros)));
        let mut unattributed: Vec<UnattributedRework> = unattributed
            .into_iter()
            .map(|((id, _), mut entry)| {
                if !tasks.get(&id).is_some_and(|task| task.readable) {
                    entry.thread_id = None;
                }
                entry
            })
            .collect();
        unattributed.sort_by_key(|u| std::cmp::Reverse((u.sent_back, u.review_usd_micros)));
        Ok(Self {
            workspace_id: query.workspace_id,
            since: query.since,
            until: query.until,
            truncated: rows.truncated,
            groups,
            unattributed,
        })
    }
}

impl UnattributedRework {
    fn none(thread_id: Uuid, reason: UnattributedReason) -> Self {
        Self {
            thread_id: Some(ThreadId(thread_id)),
            reason,
            rounds: 0,
            sent_back: 0,
            review_usd_micros: 0,
        }
    }
}

/// Directories an area is named by, at most.
const AREA_DEPTH: usize = 2;

/// The one place a footprint's items share, as [`ReworkGroup::area`] says it.
fn area(items: &[FootprintItem]) -> Option<String> {
    let places: Vec<Vec<String>> = items.iter().filter_map(place).collect();
    let (first, rest) = places.split_first()?;
    let shared = rest.iter().fold(first.len(), |shared, other| {
        first
            .iter()
            .zip(other)
            .take(shared)
            .take_while(|(a, b)| a == b)
            .count()
    });
    if shared == 0 {
        return Some(".".into());
    }
    Some(first[..shared].join("/"))
}

/// The directories an item is under. A branch, a lane or a slot is not a
/// place in the repository.
fn place(item: &FootprintItem) -> Option<Vec<String>> {
    let key = item.key();
    match item.kind {
        FootprintKind::Path | FootprintKind::Glob => {
            let mut parts: Vec<&str> = key.split('/').collect();
            // What follows the last slash is a file, or a glob's half a name.
            // A path that ends in a directory's name keeps it.
            let last = parts.pop().unwrap_or_default();
            if item.kind == FootprintKind::Path && !last.contains('.') {
                parts.push(last);
            }
            Some(
                parts
                    .into_iter()
                    .filter(|part| !part.is_empty() && *part != ".")
                    .take(AREA_DEPTH)
                    .map(str::to_owned)
                    .collect(),
            )
        }
        FootprintKind::Crate => Some(vec![key]),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn thread(n: u128) -> ThreadId {
        ThreadId(uuid::Uuid::from_u128(n))
    }

    fn claim(n: u128) -> ClaimLeaseId {
        ClaimLeaseId(uuid::Uuid::from_u128(n))
    }

    fn query() -> ReworkQuery {
        ReworkQuery {
            workspace_id: WorkspaceId(uuid::Uuid::from_u128(9)),
            reader: MemberId(uuid::Uuid::from_u128(8)),
            since: None,
            until: None,
        }
    }

    fn verdict(task: u128, by: Option<u128>, sent_back: bool) -> VerdictRow {
        VerdictRow {
            thread_id: thread(task),
            author_claim: by.map(claim),
            sent_back,
        }
    }

    fn review(task: Option<u128>, by: Option<u128>, usd: i64) -> ReviewSpendRow {
        ReviewSpendRow {
            review_thread_id: thread(900),
            change: task.map(thread),
            author_claim: by.map(claim),
            usd_micros: usd,
        }
    }

    fn wrote(by: u128, model: &str, effort: &str, usd: i64) -> ClaimSpendRow {
        ClaimSpendRow {
            claim: claim(by),
            model: model.into(),
            effort: (!effort.is_empty()).then(|| effort.into()),
            usd_micros: usd,
        }
    }

    fn item(kind: FootprintKind, value: &str) -> FootprintItem {
        FootprintItem {
            kind,
            value: value.into(),
        }
    }

    fn task(n: u128, path: &str) -> ReviewedTask {
        ReviewedTask {
            thread_id: thread(n),
            readable: true,
            kind: "change".into(),
            repo: Some("acme/app".into()),
            footprint: vec![item(FootprintKind::Path, path)],
        }
    }

    #[test]
    fn a_send_back_and_the_review_that_found_it_are_charged_to_whoever_wrote_that_round() {
        // One model wrote round 11 and was sent back; another wrote round 12
        // of the same task, which was approved.
        let rows = ReworkRows {
            verdicts: vec![verdict(1, Some(11), true), verdict(1, Some(12), false)],
            reviews: vec![review(Some(1), Some(11), 70), review(Some(1), Some(12), 30)],
            claims: vec![
                wrote(11, "small", "low", 100),
                wrote(12, "big", "high", 500),
            ],
            tasks: vec![task(1, "src/api/users.rs")],
            truncated: false,
        };
        let rework = Rework::from_rows(query(), &rows).unwrap();
        assert!(rework.unattributed.is_empty());
        let [small, big] = rework.groups.as_slice() else {
            panic!("{rework:?}");
        };
        assert_eq!(small.model, "small");
        assert_eq!(small.effort.as_deref(), Some("low"));
        assert_eq!(small.area.as_deref(), Some("src/api"));
        assert_eq!(small.repo.as_deref(), Some("acme/app"));
        assert_eq!((small.rounds, small.sent_back), (1, 1));
        assert_eq!(
            (small.review_usd_micros, small.written_usd_micros),
            (70, 100)
        );
        assert_eq!(big.model, "big");
        assert_eq!((big.rounds, big.sent_back), (1, 0));
        assert_eq!((big.review_usd_micros, big.written_usd_micros), (30, 500));
    }

    #[test]
    fn a_round_that_several_verdicts_read_is_one_round() {
        let rows = ReworkRows {
            // Newest first: two approvals, then the send-back that ended it.
            verdicts: vec![
                verdict(1, Some(11), true),
                verdict(1, Some(11), false),
                verdict(1, Some(11), false),
            ],
            claims: vec![wrote(11, "small", "low", 100)],
            tasks: vec![task(1, "src/api")],
            ..Default::default()
        };
        let rework = Rework::from_rows(query(), &rows).unwrap();
        assert_eq!(
            (rework.groups[0].rounds, rework.groups[0].sent_back),
            (1, 1)
        );
        assert_eq!(rework.groups[0].written_usd_micros, 100);
    }

    #[test]
    fn a_claim_held_through_send_backs_has_a_round_for_each_hand_over() {
        let of = |verdicts: &[bool]| {
            let rows = ReworkRows {
                verdicts: verdicts.iter().map(|&b| verdict(1, Some(11), b)).collect(),
                reviews: vec![review(Some(1), Some(11), 7)],
                claims: vec![wrote(11, "small", "low", 100)],
                ..Default::default()
            };
            let rework = Rework::from_rows(query(), &rows).unwrap();
            (rework.groups[0].rounds, rework.groups[0].sent_back)
        };
        assert_eq!(
            of(&[false, true, true]),
            (3, 2),
            "sent back twice, then approved"
        );
        assert_eq!(of(&[true, false, true]), (2, 2), "and sent back again");
        assert_eq!(of(&[]), (1, 0), "a review with no verdict yet");
    }

    #[test]
    fn one_task_in_two_areas_or_at_two_efforts_is_two_groups() {
        let rows = ReworkRows {
            verdicts: vec![
                verdict(1, Some(11), false),
                verdict(2, Some(21), false),
                verdict(1, Some(12), false),
            ],
            claims: vec![
                wrote(11, "small", "low", 1),
                wrote(21, "small", "low", 1),
                wrote(12, "small", "", 1),
            ],
            tasks: vec![task(1, "src/api"), task(2, "docs/a.md")],
            ..Default::default()
        };
        let rework = Rework::from_rows(query(), &rows).unwrap();
        let mut seen: Vec<_> = rework
            .groups
            .iter()
            .map(|g| (g.area.as_deref().unwrap(), g.effort.as_deref()))
            .collect();
        seen.sort_unstable();
        assert_eq!(
            seen,
            [
                ("docs", Some("low")),
                ("src/api", None),
                ("src/api", Some("low"))
            ]
        );
    }

    #[test]
    fn what_cannot_be_charged_is_listed_with_the_reason_and_nothing_is_lost() {
        let rows = ReworkRows {
            verdicts: vec![
                verdict(1, None, true),
                verdict(2, Some(21), true),
                verdict(3, Some(31), true),
                verdict(4, Some(41), true),
            ],
            reviews: vec![
                review(Some(1), None, 1),
                review(Some(2), Some(21), 2),
                review(Some(3), Some(31), 4),
                review(Some(4), Some(41), 8),
                review(None, None, 16),
            ],
            claims: vec![
                wrote(31, "small", "low", 5),
                wrote(31, "small", "high", 5),
                wrote(41, "small", "low", 5),
            ],
            tasks: [1, 3, 4, 900]
                .map(|n| ReviewedTask {
                    footprint: vec![],
                    ..task(n, "src")
                })
                .into(),
            truncated: false,
        };
        let rework = Rework::from_rows(query(), &rows).unwrap();
        let reasons: Vec<_> = rework
            .unattributed
            .iter()
            .map(|u| (u.thread_id, u.reason, u.sent_back, u.review_usd_micros))
            .collect();
        assert_eq!(
            reasons,
            [
                (Some(thread(3)), UnattributedReason::SeveralModels, 1, 4),
                // The caller may not read task 2: it is counted and not named.
                (None, UnattributedReason::NoUsage, 1, 2),
                (Some(thread(1)), UnattributedReason::NoClaim, 1, 1),
                (Some(thread(900)), UnattributedReason::NoChange, 0, 16),
            ]
        );
        let charged: i64 = rework.groups.iter().map(|g| g.review_usd_micros).sum();
        let listed: i64 = rework
            .unattributed
            .iter()
            .map(|u| u.review_usd_micros)
            .sum();
        assert_eq!(charged + listed, 31, "every review dollar is in one place");
        assert_eq!(rework.groups[0].area, None, "no footprint, no area");
    }

    #[test]
    fn an_area_is_the_directory_the_whole_footprint_shares() {
        use FootprintKind::{Branch, Crate, Glob, Path};
        let of = |items: &[(FootprintKind, &str)]| {
            area(&items.iter().map(|(k, v)| item(*k, v)).collect::<Vec<_>>())
        };
        for (items, want) in [
            (
                vec![(Path, "crates/store/src/lib.rs")],
                Some("crates/store"),
            ),
            (
                vec![(Path, "./crates/store/src"), (Glob, "crates/types/**")],
                Some("crates"),
            ),
            (vec![(Path, "docs/Guide.md")], Some("docs")),
            (vec![(Path, "docs"), (Path, "src")], Some(".")),
            (vec![(Path, "README.md")], Some(".")),
            (vec![(Glob, "**")], Some(".")),
            // Half a name is not a directory.
            (vec![(Glob, "src/api*")], Some("src")),
            (vec![(Crate, "store")], Some("store")),
            (vec![(Crate, "store"), (Crate, "types")], Some(".")),
            // A branch says nothing about where the work is.
            (
                vec![(Branch, "feat/x"), (Path, "src/api/a.rs")],
                Some("src/api"),
            ),
            (vec![(Branch, "feat/x")], None),
            (vec![], None),
        ] {
            assert_eq!(of(&items).as_deref(), want, "{items:?}");
        }
    }

    #[test]
    fn the_answer_names_no_member() {
        let rows = ReworkRows {
            verdicts: vec![verdict(1, Some(11), true), verdict(2, None, true)],
            claims: vec![wrote(11, "small", "low", 1)],
            ..Default::default()
        };
        let said = serde_json::to_string(&Rework::from_rows(query(), &rows).unwrap()).unwrap();
        assert!(
            !said.contains("member") && !said.contains("claim_lease"),
            "{said}"
        );
    }

    #[test]
    fn a_window_that_ends_before_it_starts_is_refused() {
        let now = Utc::now();
        let backwards = ReworkQuery {
            since: Some(now),
            until: Some(now),
            ..query()
        };
        assert!(backwards.validate().is_err());
        assert!(query().validate().is_ok());
    }
}
