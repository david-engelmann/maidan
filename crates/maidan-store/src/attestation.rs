//! Attestation tiers: how far each piece of evidence handed to review can be
//! trusted, judged once in the hand-off's transaction and pinned in the packet
//! (Open Work Next 3). Both backends gather the facts; the rules live here
//! once.

use std::collections::HashSet;

use maidan_types::{
    is_qualifying_pass, AttestationTier, CiEvidence, DeliveredCi, EvidenceAttestation,
    EvidenceKind, EvidenceManifest, LandColor, LandGateStatus, MemberId,
};

/// Who put a piece of evidence in front of the reviewers: the member, and the
/// delegate that acted with the member's token when there was one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Author {
    pub member: MemberId,
    pub actor: Option<MemberId>,
    /// Written before migration 0147 recorded who acted, by a member who has
    /// delegated at some point: a delegate may have carried it, and which one
    /// is not known.
    pub actor_unknown: bool,
}

impl Author {
    /// A worker's evidence is the work's own account, whoever's token carried
    /// it: a delegate that worked the thread does not launder its evidence
    /// through a member who did not. Evidence whose actor is unknown is not
    /// shown to be independent, so it counts as the work's own.
    fn is_worker(&self, workers: &HashSet<MemberId>) -> bool {
        self.actor_unknown
            || workers.contains(&self.member)
            || self.actor.is_some_and(|a| workers.contains(&a))
    }

    fn tier(&self, workers: &HashSet<MemberId>) -> AttestationTier {
        if self.is_worker(workers) {
            AttestationTier::SelfReported
        } else {
            AttestationTier::Attached
        }
    }
}

/// A land-gate verdict as the close gate reads it.
#[derive(Debug, Clone)]
pub(crate) struct RecordedPass {
    pub status: LandGateStatus,
    pub land: LandColor,
    pub recorded_by: MemberId,
    pub artifact_sha: Option<String>,
    pub owner_id: Option<MemberId>,
    pub assignee_id: Option<MemberId>,
    /// The recorder, or the delegate that recorded with its token, owned,
    /// holds or once held the thread.
    pub worked: bool,
    pub skilled: bool,
}

impl RecordedPass {
    /// The close gate's own test, so a pass that would not let the thread
    /// close never verifies its evidence either.
    pub fn qualifies(&self) -> bool {
        is_qualifying_pass(
            self.status,
            self.land,
            self.recorded_by,
            self.owner_id,
            self.assignee_id,
            self.worked,
            self.skilled,
        )
    }
}

/// The thread's land-gate row as the close gate reads it.
#[derive(Debug, Clone)]
pub(crate) enum GateReading {
    /// No row: the gate is not armed.
    Unarmed,
    /// Armed, with no verdict recorded yet.
    Pending,
    Recorded(RecordedPass),
}

/// The tier of every piece of evidence in `manifest`, in a fixed order (the
/// result, the artifacts as the manifest sorts them, the land-gate pass, then
/// the checks) so the same facts always give the same root.
///
/// - `self_reported`: the result or an artifact put there by one of the
///   thread's workers (or a delegate that worked it), or checks that passed
///   but that the work could have made pass.
/// - `attached`: the result or an artifact put there by anyone else.
/// - `verified`: a land-gate pass standing at the hand-off that the close gate
///   would accept, or checks that passed on every commit delivered and that
///   the work could not have made pass.
pub(crate) fn attest(
    manifest: &EvidenceManifest,
    result_author: Option<Author>,
    link_authors: &[(String, Author)],
    workers: &HashSet<MemberId>,
    gate: &GateReading,
) -> Vec<EvidenceAttestation> {
    let mut out = Vec::new();
    if let (Some(result), Some(author)) = (&manifest.result, result_author) {
        out.push(EvidenceAttestation {
            kind: EvidenceKind::Result,
            sha256: Some(result.sha256.clone()),
            tier: author.tier(workers),
            attested_by: Some(author.member),
        });
    }
    for sha in &manifest.artifacts {
        if let Some((_, author)) = link_authors.iter().find(|(s, _)| s == sha) {
            out.push(EvidenceAttestation {
                kind: EvidenceKind::Artifact,
                sha256: Some(sha.clone()),
                tier: author.tier(workers),
                attested_by: Some(author.member),
            });
        }
    }
    if let GateReading::Recorded(pass) = gate
        && pass.qualifies()
    {
        out.push(EvidenceAttestation {
            kind: EvidenceKind::LandGate,
            sha256: pass.artifact_sha.clone(),
            tier: AttestationTier::Verified,
            attested_by: Some(pass.recorded_by),
        });
    }
    out.extend(attest_ci(&manifest.ci));
    out
}

/// What the checks speak for: nothing until all of them passed.
pub(crate) fn attest_ci(checks: &[CiEvidence]) -> Option<EvidenceAttestation> {
    let tier = match DeliveredCi::of(checks) {
        DeliveredCi::Verified => AttestationTier::Verified,
        DeliveredCi::Unproven(_) => AttestationTier::SelfReported,
        DeliveredCi::Unknown | DeliveredCi::Failed | DeliveredCi::Running => return None,
    };
    Some(EvidenceAttestation {
        kind: EvidenceKind::Ci,
        sha256: None,
        tier,
        attested_by: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use maidan_types::{ResultEvidence, ThreadId};

    fn member(n: u128) -> MemberId {
        MemberId(uuid::Uuid::from_u128(n))
    }

    fn manifest(result_by: Option<MemberId>, artifacts: &[&str]) -> EvidenceManifest {
        EvidenceManifest {
            thread_id: ThreadId(uuid::Uuid::nil()),
            result: result_by.map(|by| ResultEvidence {
                sha256: "r".repeat(64),
                produced_by: by,
            }),
            artifacts: artifacts.iter().map(|s| s.to_string()).collect(),
            ci: Vec::new(),
            attestations: Vec::new(),
        }
    }

    fn by(m: MemberId) -> Author {
        Author {
            member: m,
            actor: Some(m),
            actor_unknown: false,
        }
    }

    fn pass(recorded_by: MemberId, worked: bool, skilled: bool, land: LandColor) -> GateReading {
        GateReading::Recorded(RecordedPass {
            status: LandGateStatus::Pass,
            land,
            recorded_by,
            artifact_sha: Some("a".repeat(64)),
            owner_id: Some(member(9)),
            assignee_id: None,
            worked,
            skilled,
        })
    }

    #[test]
    fn a_workers_evidence_is_self_reported_and_anyone_elses_is_attached() {
        let (worker, owner) = (member(1), member(2));
        let workers = HashSet::from([worker]);
        let (a, b) = ("a".repeat(64), "b".repeat(64));
        let tiers = attest(
            &manifest(Some(worker), &[&a, &b]),
            Some(by(worker)),
            &[(a.clone(), by(worker)), (b.clone(), by(owner))],
            &workers,
            &GateReading::Unarmed,
        );
        let got: Vec<_> = tiers.iter().map(|t| (t.kind, t.tier)).collect();
        assert_eq!(
            got,
            vec![
                (EvidenceKind::Result, AttestationTier::SelfReported),
                (EvidenceKind::Artifact, AttestationTier::SelfReported),
                (EvidenceKind::Artifact, AttestationTier::Attached),
            ]
        );
        assert!(!maidan_types::self_reported_only(&tiers));
        assert!(maidan_types::self_reported_only(&tiers[..2]));
    }

    #[test]
    fn a_delegate_that_worked_the_thread_does_not_launder_its_evidence() {
        let (worker, reviewer) = (member(1), member(3));
        let workers = HashSet::from([worker]);
        let borrowed = Author {
            member: reviewer,
            actor: Some(worker),
            actor_unknown: false,
        };
        let a = "a".repeat(64);
        let tiers = attest(
            &manifest(Some(reviewer), &[&a]),
            Some(borrowed),
            &[(a.clone(), borrowed)],
            &workers,
            &GateReading::Unarmed,
        );
        assert!(tiers
            .iter()
            .all(|t| t.tier == AttestationTier::SelfReported));
        assert!(tiers.iter().all(|t| t.attested_by == Some(reviewer)));
    }

    #[test]
    fn evidence_whose_actor_is_unknown_is_not_shown_to_be_independent() {
        let (worker, owner) = (member(1), member(2));
        let workers = HashSet::from([worker]);
        let a = "a".repeat(64);
        let unknown = Author {
            member: owner,
            actor: None,
            actor_unknown: true,
        };
        let tiers = attest(
            &manifest(None, &[&a]),
            None,
            &[(a.clone(), unknown)],
            &workers,
            &GateReading::Unarmed,
        );
        assert_eq!(tiers[0].tier, AttestationTier::SelfReported);
        assert_eq!(tiers[0].attested_by, Some(owner));
    }

    #[test]
    fn only_a_pass_the_close_gate_would_accept_is_verified() {
        let (worker, verifier) = (member(1), member(4));
        let workers = HashSet::from([worker]);
        let m = manifest(Some(worker), &[]);
        let verified = |gate: &GateReading| {
            attest(&m, Some(by(worker)), &[], &workers, gate)
                .iter()
                .any(|t| t.tier == AttestationTier::Verified)
        };
        assert!(verified(&pass(verifier, false, true, LandColor::Green)));
        assert!(!verified(&pass(verifier, false, true, LandColor::Amber)));
        assert!(!verified(&pass(verifier, false, false, LandColor::Green)));
        assert!(!verified(&pass(verifier, true, true, LandColor::Green)));
        assert!(!verified(&pass(member(9), false, true, LandColor::Green)));
        assert!(!verified(&GateReading::Pending));
        assert!(!verified(&GateReading::Unarmed));
    }

    #[test]
    fn checks_that_passed_are_verified_unless_the_work_could_have_made_them() {
        use maidan_types::{CiStatus, CiUnproven};
        let worker = member(1);
        let tier = |status, unproven| {
            let mut m = manifest(Some(worker), &[]);
            m.ci = vec![CiEvidence {
                repo: "acme/app".into(),
                pull_number: 7,
                head_sha: "a".repeat(40),
                status,
                failing_jobs: Vec::new(),
                unproven,
            }];
            let tiers = attest(
                &m,
                Some(by(worker)),
                &[],
                &HashSet::from([worker]),
                &GateReading::Unarmed,
            );
            assert_eq!(tiers[0].kind, EvidenceKind::Result);
            let ci = tiers.get(1);
            assert!(ci.is_none_or(|t| t.kind == EvidenceKind::Ci && t.attested_by.is_none()));
            (ci.map(|t| t.tier), maidan_types::self_reported_only(&tiers))
        };
        assert_eq!(
            tier(CiStatus::Success, None),
            (Some(AttestationTier::Verified), false)
        );
        for doubt in [
            CiUnproven::WorkflowsDiffer,
            CiUnproven::NoActionsJob,
            CiUnproven::WorkflowsUnread,
        ] {
            assert_eq!(
                tier(CiStatus::Success, Some(doubt)),
                (Some(AttestationTier::SelfReported), true),
                "{doubt:?}"
            );
        }
        for silent in [CiStatus::Pending, CiStatus::Failure, CiStatus::Unreadable] {
            assert_eq!(tier(silent, None), (None, true), "{silent:?}");
        }
    }

    #[test]
    fn no_evidence_never_warns() {
        let tiers = attest(
            &manifest(None, &[]),
            None,
            &[],
            &HashSet::new(),
            &GateReading::Unarmed,
        );
        assert!(tiers.is_empty());
        assert!(!maidan_types::self_reported_only(&tiers));
    }
}
