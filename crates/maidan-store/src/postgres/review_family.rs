//! Second-family review routing on Postgres (S4).

use chrono::Utc;
use maidan_types::{
    provider_family, review_family_for, ClaimDecline, ClaimLeaseId, Event, MemberId, StoredEvent,
    TaskAttributes, TaskKind, ThreadId, WorkspaceId,
};
use sqlx::Row;
use uuid::Uuid;

use super::{events, footprints, thread_attributes, threads};
use crate::error::StoreError;

/// When change `thread_id` enters review, spawn its review child, claimable by
/// any member whose usage never named its author's family, unless it is not a
/// change or a live review child already exists. The author's family is read
/// from the latest usage record the change's claimant reported on it; when
/// none is named there is nothing to route away from, and no child is spawned.
pub(crate) async fn spawn_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    thread_id: ThreadId,
    actor_id: MemberId,
) -> Result<Vec<StoredEvent>, StoreError> {
    let kind: Option<String> =
        sqlx::query_scalar("SELECT kind FROM maidan_thread_attributes WHERE thread_id = $1")
            .bind(thread_id.0)
            .fetch_optional(&mut **tx)
            .await?;
    if kind.is_some_and(|kind| kind != TaskKind::Change.as_str()) {
        return Ok(Vec::new());
    }
    // A workspace that turned review children off spawns none.
    let setting: String = sqlx::query_scalar(
        "SELECT w.review_children FROM maidan_threads t
         JOIN maidan_channels ch ON ch.id = t.channel_id
         JOIN maidan_workspaces w ON w.id = ch.workspace_id
         WHERE t.id = $1",
    )
    .bind(thread_id.0)
    .fetch_one(&mut **tx)
    .await?;
    if setting == maidan_types::ReviewChildren::Off.as_str() {
        return Ok(Vec::new());
    }
    let live_child: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM maidan_threads t
         JOIN maidan_thread_attributes a ON a.thread_id = t.id
         WHERE t.parent_thread_id = $1 AND a.kind = 'review'
           AND t.tombstoned_at IS NULL AND t.state NOT IN ('closed', 'archived')",
    )
    .bind(thread_id.0)
    .fetch_one(&mut **tx)
    .await?;
    if live_child > 0 {
        return Ok(Vec::new());
    }
    // The author is the change's claimant (else its creator); only that
    // seat's own usage records name its family, latest first, ties broken by
    // record id so the pick is deterministic.
    let usage = sqlx::query(
        "SELECT ul.provider, ul.model FROM maidan_usage_ledger ul
         JOIN maidan_threads t ON t.id = ul.thread_id
         JOIN maidan_channels ch ON ch.id = t.channel_id
         WHERE ul.thread_id = $1 AND ul.workspace_id = ch.workspace_id
           AND ul.reporter_id = COALESCE(t.assignee_id, t.created_by)
         ORDER BY ul.accepted_at DESC, ul.usage_report_id DESC LIMIT 1",
    )
    .bind(thread_id.0)
    .fetch_optional(&mut **tx)
    .await?;
    let author = match &usage {
        Some(row) => provider_family(
            row.try_get::<Option<String>, _>("provider")?.as_deref(),
            &row.try_get::<String, _>("model")?,
        ),
        None => None,
    };
    // Routing needs the author's family; with none named nothing is spawned.
    let Some(author) = author else {
        return Ok(Vec::new());
    };
    let review = review_family_for(Some(author));
    let place = sqlx::query(
        "SELECT t.channel_id, ch.workspace_id FROM maidan_threads t
         JOIN maidan_channels ch ON ch.id = t.channel_id WHERE t.id = $1",
    )
    .bind(thread_id.0)
    .fetch_one(&mut **tx)
    .await?;
    let channel_id: Uuid = place.try_get("channel_id")?;
    let workspace_id: Uuid = place.try_get("workspace_id")?;
    // The database's clock, like every other thread: claim_next ages a thread
    // by `created_at` against it (#1586).
    // The review names what it reviews: the change's latest delivered pull
    // request and head.
    let delivered = sqlx::query(&crate::review_family::delivered_head_sql("$1"))
        .bind(thread_id.0)
        .fetch_optional(&mut **tx)
        .await?
        .map(|row| -> Result<(String, i64, String), sqlx::Error> {
            Ok((
                row.try_get("repo")?,
                row.try_get("pull_number")?,
                row.try_get("commit_sha")?,
            ))
        })
        .transpose()?;
    let (title, description) = crate::review_family::child_naming(delivered);
    let row = sqlx::query(
        "INSERT INTO maidan_threads (id, channel_id, parent_thread_id, title, description, created_by)
         VALUES ($1, $2, $3, $4, $6, $5)
         RETURNING id, channel_id, parent_thread_id, title, description, state, created_at, updated_at, tombstoned_at, assignee_id, assignment_expires_at, claim_lease_id, work_started_at, owner_id, created_by",
    )
    .bind(Uuid::now_v7())
    .bind(channel_id)
    .bind(thread_id.0)
    .bind(&title)
    .bind(actor_id.0)
    .bind(description.as_deref())
    .fetch_one(&mut **tx)
    .await?;
    let thread = threads::row_to_thread(&row)?;
    let now = thread.created_at;
    // The review is served where its change is: a seat that claims, or wakes
    // on queue depth, filtered by engine or repository would otherwise never
    // see it. A change that names its repository only in its footprint lends
    // the review that one. The review takes no footprint: it reads and never
    // writes, so it holds nothing another claim could wait on.
    let change = thread_attributes::get_on(tx, thread_id).await?;
    let repo = match change.repo {
        Some(repo) => Some(repo),
        None => footprints::get_on(tx, thread_id)
            .await?
            .map(|footprint| footprint.repo),
    };
    let attributes = TaskAttributes {
        kind: TaskKind::Review,
        engine: change.engine,
        lane: change.lane,
        repo,
        ..TaskAttributes::default()
    };
    thread_attributes::insert_on(tx, thread.id, &attributes).await?;
    sqlx::query(
        "UPDATE maidan_thread_attributes SET review_family = $1, author_family = $2 WHERE thread_id = $3",
    )
    .bind(review)
    .bind(author)
    .bind(thread.id.0)
    .execute(&mut **tx)
    .await?;
    thread_attributes::apply_default_engine_on(tx, thread.id).await?;
    let (child_id, channel) = (thread.id, thread.channel_id);
    let created = events::append_in_tx(
        tx,
        &Event::ThreadCreated {
            occurred_at: now,
            workspace_id: WorkspaceId(workspace_id),
            channel_id: channel,
            thread,
        },
    )
    .await?;
    // The routing lives in the attributes row; say it on the log too, so
    // replay and projections see it (#1572).
    let attributes = thread_attributes::get_on(tx, child_id).await?;
    let routed = events::append_in_tx(
        tx,
        &Event::ThreadAttributesSet {
            occurred_at: now,
            workspace_id: WorkspaceId(workspace_id),
            channel_id: channel,
            thread_id: child_id,
            attributes,
            author_family: Some(author.to_owned()),
            actor_id,
        },
    )
    .await?;
    Ok(vec![created, routed])
}

/// Refuse handing review `thread_id` to `member_id` when the member's family
/// wrote the change it reviews (see [`crate::review_family::shared_family`]),
/// with an error naming the family rather than a silent miss.
pub(crate) async fn refuse_same_family_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    thread_id: ThreadId,
    member_id: MemberId,
) -> Result<(), StoreError> {
    // Refuse before locking: a refused claim's transaction is rolled back only
    // when sqlx next uses its connection, and a row lock held until then makes
    // a concurrent claim-next `SKIP LOCKED` past a thread it may take.
    if let Some(family) = shared_family_of(tx, thread_id, member_id).await? {
        return Err(crate::review_family::same_family_refusal(&family));
    }
    // Then take the thread row lock and read again in a later snapshot, so an
    // author family whose `thread_attributes::set` held the lock before us is
    // seen; that set then sees our assignee when it runs after us.
    sqlx::query("SELECT 1 FROM maidan_threads WHERE id = $1 FOR UPDATE")
        .bind(thread_id.0)
        .fetch_optional(&mut **tx)
        .await?;
    match shared_family_of(tx, thread_id, member_id).await? {
        Some(family) => Err(crate::review_family::same_family_refusal(&family)),
        None => Ok(()),
    }
}

async fn shared_family_of(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    thread_id: ThreadId,
    member_id: MemberId,
) -> Result<Option<String>, StoreError> {
    Ok(sqlx::query_scalar(&format!(
        "SELECT {}",
        crate::review_family::shared_family("$1", "$2")
    ))
    .bind(member_id.0)
    .bind(thread_id.0)
    .fetch_one(&mut **tx)
    .await?)
}

/// Refuse storing a review's result when the holder's usage, or the result
/// itself, names the author's family (#1703); see
/// [`crate::review_family::result_refusal`]. Runs before the fenced result
/// write and holds no lock: a usage report that races it is the holder racing
/// its own result, which is the same as reporting after it.
pub(crate) async fn refuse_result(
    pool: &sqlx::PgPool,
    thread_id: ThreadId,
    member_id: MemberId,
    lease_id: ClaimLeaseId,
    result: &serde_json::Value,
) -> Result<(), StoreError> {
    let Some(row) = sqlx::query(&crate::review_family::result_judgement("$1", "$2", "$3"))
        .bind(member_id.0)
        .bind(thread_id.0)
        .bind(lease_id.0)
        .fetch_optional(pool)
        .await?
    else {
        return Ok(());
    };
    let author: String = row.try_get("author_family")?;
    let shared: Option<String> = row.try_get("shared_family")?;
    let served = maidan_types::served_families(result);
    match crate::review_family::result_refusal(&author, shared.as_deref(), &served) {
        Some(refusal) => Err(refusal),
        None => Ok(()),
    }
}

/// Refuse a `decline` the thread cannot carry: an `own_family` decline
/// needs a review that names its author's family. The lease fence is read
/// first, live at `lease_clock` as the release's own fence reads it, so a
/// caller that does not hold the claim, or whose lease lapsed, learns only
/// `NotFound` (the release answers it `claim-lost`) before anything about
/// the thread's attributes. Called before the release takes the
/// thread's row lock, so a refusal holds no lock while its transaction waits
/// to be rolled back; the release's own fence runs again under the lock, and
/// a review's author family is set once, so the answer cannot go stale.
pub(crate) async fn refuse_unfounded_decline_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    thread_id: ThreadId,
    member_id: MemberId,
    lease_id: ClaimLeaseId,
    decline: ClaimDecline,
    lease_clock: chrono::DateTime<Utc>,
) -> Result<(), StoreError> {
    let held = sqlx::query(
        "SELECT a.kind, a.author_family FROM maidan_threads t
         LEFT JOIN maidan_thread_attributes a ON a.thread_id = t.id
         WHERE t.id = $1 AND t.assignee_id = $2 AND t.claim_lease_id = $3
           AND t.tombstoned_at IS NULL
           AND (t.assignment_expires_at IS NULL OR t.assignment_expires_at >= $4)",
    )
    .bind(thread_id.0)
    .bind(member_id.0)
    .bind(lease_id.0)
    .bind(lease_clock)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(StoreError::NotFound)?;
    match decline {
        ClaimDecline::OwnFamily => {
            let kind: Option<String> = held.try_get("kind")?;
            let author: Option<String> = held.try_get("author_family")?;
            if kind.as_deref() != Some(TaskKind::Review.as_str()) || author.is_none() {
                return Err(crate::review_family::decline_without_family());
            }
        }
        // Whether a head fetches, a subject exists or a quota is spent is the
        // claimant's to know; any thread may be declined so, by its holder.
        ClaimDecline::Unworkable | ClaimDecline::NoCapacity { .. } => {}
    }
    Ok(())
}

/// Record that `member_id` declines `thread_id`, so `claim_next` stops handing
/// it to that member (see [`crate::review_family::declined_by`]). On the
/// release's transaction, after its lease fence and after
/// [`refuse_unfounded_decline_in_tx`]: only the holder of the live claim
/// records a decline, so the member and the thread are in one workspace. A
/// repeat decline of the same thread keeps one row and moves its time.
pub(crate) async fn record_decline_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    thread_id: ThreadId,
    member_id: MemberId,
    decline: ClaimDecline,
) -> Result<(), StoreError> {
    sqlx::query(
        "INSERT INTO maidan_claim_declines (thread_id, member_id, reason, declined_at)
         VALUES ($1, $2, $3, $4)
         ON CONFLICT (thread_id, member_id)
         DO UPDATE SET reason = excluded.reason, declined_at = excluded.declined_at",
    )
    .bind(thread_id.0)
    .bind(member_id.0)
    .bind(decline.as_str())
    .bind(Utc::now())
    .execute(&mut **tx)
    .await?;
    Ok(())
}
