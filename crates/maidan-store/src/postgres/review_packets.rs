//! Review packets: what a thread put in front of its reviewers at each
//! `start_review`, pinned by content hash (migration 0145). Written in the
//! transition's own transaction and never updated.

use std::collections::HashSet;

use chrono::{DateTime, Utc};
use maidan_types::{
    checks_ended_since, result_sha256, self_reported_only, EvidenceAttestation, EvidenceKind,
    EvidenceManifest, MemberId, ResultEvidence, ReviewPacket, ThreadId,
};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::attestation::{attest, attest_ci, Author};
use crate::error::StoreError;

fn row_to_packet(row: &sqlx::postgres::PgRow) -> Result<ReviewPacket, StoreError> {
    Ok(with_warning(ReviewPacket {
        id: row.get::<Uuid, _>("id"),
        thread_id: ThreadId(row.get::<Uuid, _>("thread_id")),
        requested_by: MemberId(row.get::<Uuid, _>("requested_by")),
        thread_version: row.get::<i64, _>("thread_version"),
        manifest: serde_json::from_value(row.get::<serde_json::Value, _>("manifest"))?,
        evidence_root: row.get("evidence_root"),
        self_reported_only: false,
        after_checks: row.get("after_checks"),
        created_at: row.get::<DateTime<Utc>, _>("created_at"),
    }))
}

/// The server's warning, from the tiers the packet pinned.
fn with_warning(mut packet: ReviewPacket) -> ReviewPacket {
    packet.self_reported_only = self_reported_only(&packet.manifest.attestations);
    packet
}

/// The thread's evidence as it stands in `tx`: its result's hash, its linked
/// artifacts and the checks on what it delivers.
pub(crate) async fn manifest_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    thread_id: ThreadId,
) -> Result<EvidenceManifest, StoreError> {
    Ok(evidence_in_tx(tx, thread_id).await?.0)
}

/// Whether the member was ever the subject of a delegation grant, so that a
/// delegate could have carried what it wrote.
const EVER_DELEGATED: &str =
    "EXISTS (SELECT 1 FROM maidan_delegation_grants g WHERE g.subject_id = {}) AS delegated";

/// The manifest and who put each piece of it there, each item read in one
/// statement so its content and its author come from the same row version.
async fn evidence_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    thread_id: ThreadId,
) -> Result<(EvidenceManifest, Option<Author>, Vec<(String, Author)>), StoreError> {
    let (result, result_author) = match sqlx::query(&format!(
        "SELECT r.result, r.produced_by, r.produced_actor_id, {}
         FROM maidan_thread_results r WHERE r.thread_id = $1",
        EVER_DELEGATED.replace("{}", "r.produced_by"),
    ))
    .bind(thread_id.0)
    .fetch_optional(&mut **tx)
    .await?
    {
        Some(row) => {
            let sha256 = result_sha256(&row.get::<serde_json::Value, _>("result"))
                .map_err(|e| StoreError::InvalidInput(e.to_string()))?;
            let by = author(
                row.get("produced_by"),
                row.get("produced_actor_id"),
                row.get("delegated"),
            );
            (
                Some(ResultEvidence {
                    sha256,
                    produced_by: by.member,
                }),
                Some(by),
            )
        }
        None => (None, None),
    };
    let links: Vec<(String, Author)> = sqlx::query(&format!(
        "SELECT a.sha256, a.linked_by, a.linked_actor_id, {}
         FROM maidan_thread_artifacts a WHERE a.thread_id = $1 ORDER BY a.sha256",
        EVER_DELEGATED.replace("{}", "a.linked_by"),
    ))
    .bind(thread_id.0)
    .fetch_all(&mut **tx)
    .await?
    .iter()
    .map(|row| {
        (
            row.get::<String, _>("sha256"),
            author(
                row.get("linked_by"),
                row.get("linked_actor_id"),
                row.get("delegated"),
            ),
        )
    })
    .collect();
    let manifest = EvidenceManifest {
        thread_id,
        result,
        artifacts: links.iter().map(|(sha, _)| sha.clone()).collect(),
        ci: super::pull_ci::delivered(&mut **tx, thread_id).await?,
        attestations: Vec::new(),
    };
    Ok((manifest, result_author, links))
}

/// Since migration 0147 every write records who acted. A row without an
/// actor predates it: the member acted when it never delegated, and who acted
/// is unknown when it did.
fn author(member: Uuid, actor: Option<Uuid>, delegated: bool) -> Author {
    let member = MemberId(member);
    Author {
        member,
        actor: actor.map(MemberId).or((!delegated).then_some(member)),
        actor_unknown: actor.is_none() && delegated,
    }
}

/// The tier of each piece of evidence in `manifest`, judged on the hand-off's
/// transaction from who put it there, who has worked the thread, and the
/// land-gate pass standing now. Pinned in the packet, so nothing that happens
/// after the hand-off moves it.
async fn attestations_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    manifest: &EvidenceManifest,
    result_author: Option<Author>,
    link_authors: &[(String, Author)],
) -> Result<Vec<EvidenceAttestation>, StoreError> {
    let thread_id = manifest.thread_id;
    let workers: HashSet<MemberId> = sqlx::query_scalar::<_, Uuid>(
        "SELECT member_id FROM maidan_thread_workers WHERE thread_id = $1",
    )
    .bind(thread_id.0)
    .fetch_all(&mut **tx)
    .await?
    .into_iter()
    .map(MemberId)
    .collect();
    let gate = super::land_gate::read_in_tx(tx, thread_id).await?;
    Ok(attest(
        manifest,
        result_author,
        link_authors,
        &workers,
        &gate,
    ))
}

/// Record the packet for a `start_review` made in `tx`.
pub(crate) async fn record_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    thread_id: ThreadId,
    requested_by: MemberId,
) -> Result<ReviewPacket, StoreError> {
    let thread_version: i64 = sqlx::query_scalar(
        "SELECT COALESCE((SELECT version FROM maidan_thread_versions WHERE thread_id = $1), 0)",
    )
    .bind(thread_id.0)
    .fetch_one(&mut **tx)
    .await?;
    let (mut manifest, result_author, link_authors) = evidence_in_tx(tx, thread_id).await?;
    manifest.attestations = attestations_in_tx(tx, &manifest, result_author, &link_authors).await?;
    insert_in_tx(tx, thread_id, requested_by, thread_version, manifest, false).await
}

/// Put the finished checks in front of the reviewers. When the thread is in
/// review and the checks on what it delivers have ended in a way its latest
/// packet does not say ([`checks_ended_since`]), write that packet again with
/// what they said. The rest of it stays as it was handed over: a result
/// changed since then is still refused, not taken up here. An approval names
/// the packet it was given on, so one that stands keeps it.
pub(crate) async fn show_ended_checks_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    thread_id: ThreadId,
) -> Result<Option<ReviewPacket>, StoreError> {
    let shown = sqlx::query(
        "SELECT p.requested_by, p.thread_version, p.manifest FROM maidan_review_packets p
         JOIN maidan_threads t ON t.id = p.thread_id
         WHERE p.id = (SELECT l.id FROM maidan_review_packets l WHERE l.thread_id = $1
                       ORDER BY l.created_at DESC, l.id DESC LIMIT 1)
           AND t.state = 'in_review'
           AND NOT EXISTS (
               SELECT 1 FROM maidan_thread_reviews r
               WHERE r.thread_id = p.thread_id AND r.decision = 'approve'
                 AND r.dismissed_at IS NULL AND r.evidence_root = p.evidence_root
                 -- A worker's own approval never counts, so it holds nothing
                 -- in place either.
                 AND NOT EXISTS (
                     SELECT 1 FROM maidan_thread_workers w
                     WHERE w.thread_id = r.thread_id
                       AND w.member_id IN (r.reviewer_id, r.actor_id)))",
    )
    .bind(thread_id.0)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(row) = shown else {
        return Ok(None);
    };
    let mut manifest: EvidenceManifest =
        serde_json::from_value(row.get::<serde_json::Value, _>("manifest"))?;
    let ci = super::pull_ci::delivered(&mut **tx, thread_id).await?;
    if !checks_ended_since(&ci, &manifest.ci) {
        return Ok(None);
    }
    manifest.attestations.retain(|a| a.kind != EvidenceKind::Ci);
    manifest.attestations.extend(attest_ci(&ci));
    manifest.ci = ci;
    let requested_by = MemberId(row.get::<Uuid, _>("requested_by"));
    insert_in_tx(
        tx,
        thread_id,
        requested_by,
        row.get("thread_version"),
        manifest,
        true,
    )
    .await
    .map(Some)
}

async fn insert_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    thread_id: ThreadId,
    requested_by: MemberId,
    thread_version: i64,
    manifest: EvidenceManifest,
    after_checks: bool,
) -> Result<ReviewPacket, StoreError> {
    let evidence_root = manifest
        .root()
        .map_err(|e| StoreError::InvalidInput(e.to_string()))?;
    let id = Uuid::now_v7();
    let created_at = Utc::now();
    sqlx::query(
        "INSERT INTO maidan_review_packets
            (id, thread_id, requested_by, thread_version, manifest, evidence_root, created_at,
             after_checks)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
    )
    .bind(id)
    .bind(thread_id.0)
    .bind(requested_by.0)
    .bind(thread_version)
    .bind(serde_json::to_value(&manifest)?)
    .bind(&evidence_root)
    .bind(created_at)
    .bind(after_checks)
    .execute(&mut **tx)
    .await?;
    Ok(with_warning(ReviewPacket {
        id,
        thread_id,
        requested_by,
        thread_version,
        manifest,
        evidence_root,
        self_reported_only: false,
        after_checks,
        created_at,
    }))
}

/// The thread's latest packet: what its current review was handed.
pub async fn latest(
    pool: &PgPool,
    thread_id: ThreadId,
) -> Result<Option<ReviewPacket>, StoreError> {
    sqlx::query(
        "SELECT id, thread_id, requested_by, thread_version, manifest, evidence_root, created_at,
                after_checks
         FROM maidan_review_packets WHERE thread_id = $1
         ORDER BY created_at DESC, id DESC LIMIT 1",
    )
    .bind(thread_id.0)
    .fetch_optional(pool)
    .await?
    .as_ref()
    .map(row_to_packet)
    .transpose()
}

/// Every packet the thread was handed, oldest first: a hand-off is never
/// updated, so the list is the thread's review history of evidence.
pub async fn list(pool: &PgPool, thread_id: ThreadId) -> Result<Vec<ReviewPacket>, StoreError> {
    sqlx::query(
        "SELECT id, thread_id, requested_by, thread_version, manifest, evidence_root, created_at,
                after_checks
         FROM maidan_review_packets WHERE thread_id = $1
         ORDER BY created_at ASC, id ASC",
    )
    .bind(thread_id.0)
    .fetch_all(pool)
    .await?
    .iter()
    .map(row_to_packet)
    .collect()
}

/// The root of the thread's latest packet, `None` before any hand-off.
pub(crate) async fn latest_root_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    thread_id: ThreadId,
) -> Result<Option<String>, StoreError> {
    Ok(sqlx::query_scalar(
        "SELECT evidence_root FROM maidan_review_packets WHERE thread_id = $1
         ORDER BY created_at DESC, id DESC LIMIT 1",
    )
    .bind(thread_id.0)
    .fetch_optional(&mut **tx)
    .await?)
}

/// Refuse a verdict that names evidence other than what the thread's current
/// review was handed, or that the thread has changed since: the reviewer would
/// be deciding on something they were not shown.
pub(crate) async fn verify_root_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    thread_id: ThreadId,
    root: &str,
) -> Result<(), StoreError> {
    let Some(latest) = latest_root_in_tx(tx, thread_id).await? else {
        return Err(StoreError::Conflict(
            "nothing was handed to review: there is no evidence to decide on. \
             Next: start_review hands the thread over, then read get_review_packet"
                .into(),
        ));
    };
    if latest != root {
        return Err(StoreError::Conflict(format!(
            "stale evidence: the current review was handed evidence_root {latest}, not {root}. \
             Next: read get_review_packet and decide on what it shows"
        )));
    }
    ensure_unchanged_in_tx(tx, thread_id, &latest).await
}

/// Refuse when the thread's evidence no longer matches what the packet with
/// `root` pinned: its content changed after the hand-off. The evidence is
/// compared, not a recomputed root, because the root also covers the tiers,
/// which were judged once at the hand-off and are not judged again.
pub(crate) async fn ensure_unchanged_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    thread_id: ThreadId,
    root: &str,
) -> Result<(), StoreError> {
    let pinned = sqlx::query(
        "SELECT manifest FROM maidan_review_packets
         WHERE thread_id = $1 AND evidence_root = $2
         ORDER BY created_at DESC, id DESC LIMIT 1",
    )
    .bind(thread_id.0)
    .bind(root)
    .fetch_optional(&mut **tx)
    .await?;
    let pinned: Option<EvidenceManifest> = match pinned {
        Some(row) => Some(serde_json::from_value(
            row.get::<serde_json::Value, _>("manifest"),
        )?),
        None => None,
    };
    let current = manifest_in_tx(tx, thread_id).await?;
    if !pinned.is_some_and(|pinned| pinned.same_evidence(&current)) {
        return Err(StoreError::Conflict(
            "the evidence changed after it was handed to review: its result or linked artifacts \
             are not what the reviewers were shown. Next: start_review again, so the review \
             covers what is there now"
                .into(),
        ));
    }
    Ok(())
}
