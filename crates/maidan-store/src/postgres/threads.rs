use chrono::{DateTime, Utc};
use maidan_types::{
    ChannelId, ChannelOccupancy, ChildThreadSummary, ClaimDecline, ClaimLeaseId, ClaimStallReason,
    DeclaredStatus, Event, MemberId, NewThread, QueueDepth, SpawnAxis, SpawnDenial, StoredEvent,
    Thread, ThreadClaimResult, ThreadId, ThreadState, WorkspaceId, DM_CHANNEL_NAME,
};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::claim_grace::ClaimGrace;
use crate::claim_next::{self, ClaimScope, ClaimSql};
use crate::error::StoreError;
use crate::postgres::budget;
use crate::postgres::events;
use crate::postgres::thread_workers;
use crate::queue_counts::{self, QueueScope, QueueSql};
use crate::store::ThreadPageQuery;
use crate::thread_access::readable_row;

pub async fn create(pool: &PgPool, new: NewThread) -> Result<Thread, StoreError> {
    validate_parent(pool, new.channel_id, new.parent_thread_id).await?;
    let id = Uuid::now_v7();
    // The thread and its default routing land together, so no claimer sees
    // it unrouted.
    let mut tx = pool.begin().await?;
    enforce_spawn_budget_on(&mut tx, new.channel_id, new.parent_thread_id).await?;
    validate_parent_on(&mut tx, new.channel_id, new.parent_thread_id).await?;
    let row = sqlx::query(
        "INSERT INTO maidan_threads (id, channel_id, parent_thread_id, title, description, created_by)
         VALUES ($1, $2, $3, $4, $5, $6)
         RETURNING id, channel_id, parent_thread_id, title, description, state, created_at, updated_at, tombstoned_at, assignee_id, assignment_expires_at, claim_lease_id, work_started_at, owner_id, created_by",
    )
    .bind(id)
    .bind(new.channel_id.0)
    .bind(new.parent_thread_id.map(|p| p.0))
    .bind(new.title.as_deref())
    .bind(new.description.as_deref())
    .bind(new.created_by.map(|m| m.0))
    .fetch_one(&mut *tx)
    .await?;
    let thread = row_to_thread(&row)?;
    super::thread_attributes::apply_default_engine_on(&mut tx, thread.id).await?;
    super::task_fingerprints::record_on(&mut tx, &thread, &maidan_types::TaskAttributes::default())
        .await?;
    tx.commit().await?;
    Ok(thread)
}

/// Insert a thread and append its `ThreadCreated` event in one transaction —
/// see the SQLite twin.
pub async fn create_with_event(
    pool: &PgPool,
    new: NewThread,
) -> Result<(Thread, StoredEvent), StoreError> {
    create_with_footprint(pool, new, None, None, None).await
}

/// [`create_with_event`], storing `footprint`, the task `attributes` and the
/// dispatch `priority` with the thread in the same transaction, so no claimer
/// ever sees the thread without them. A priority needs an attributed creator,
/// who is recorded as having set it.
pub async fn create_with_footprint(
    pool: &PgPool,
    new: NewThread,
    footprint: Option<maidan_types::Footprint>,
    attributes: Option<maidan_types::TaskAttributes>,
    priority: Option<i64>,
) -> Result<(Thread, StoredEvent), StoreError> {
    let (footprint, attributes, priority_by) =
        prepare_create(&new, footprint, attributes, priority)?;
    precheck(pool, &new).await?;
    let mut tx = pool.begin().await?;
    let created = insert_on(
        &mut tx,
        &new,
        footprint.as_ref(),
        attributes.as_ref(),
        priority_by,
        None,
    )
    .await?;
    tx.commit().await?;
    Ok(created)
}

/// What a create checks before it touches the database: valid attributes
/// and footprint, and a priority only from an attributed creator, who is
/// recorded as having set it. An empty footprint stores nothing.
#[allow(clippy::type_complexity)]
fn prepare_create(
    new: &NewThread,
    footprint: Option<maidan_types::Footprint>,
    attributes: Option<maidan_types::TaskAttributes>,
    priority: Option<i64>,
) -> Result<
    (
        Option<maidan_types::Footprint>,
        Option<maidan_types::TaskAttributes>,
        Option<(i64, MemberId)>,
    ),
    StoreError,
> {
    let attributes = attributes
        .map(|attributes| attributes.validated().map_err(StoreError::InvalidInput))
        .transpose()?;
    let priority_by = match (priority, new.created_by) {
        (Some(priority), Some(by)) => Some((priority, by)),
        (Some(_), None) => {
            return Err(StoreError::InvalidInput(
                "a priority at creation needs an attributed caller".into(),
            ));
        }
        (None, _) => None,
    };
    let footprint = footprint
        .map(|footprint| footprint.validated().map_err(StoreError::InvalidInput))
        .transpose()?
        .filter(|footprint| !footprint.items.is_empty());
    Ok((footprint, attributes, priority_by))
}

/// Create a thread that supersedes another, in one transaction: the new
/// thread, then the old one closed as `superseded` by it through
/// [`super::thread_transitions::close_abandoned_in_tx`], which moves the
/// old thread's dependents and hands it its open pull requests. The old
/// thread is not counted as holding the values the workspace keeps unique,
/// since it closes in the same commit, so a follow-up round can take the
/// ticket its predecessor holds. Any refusal (the old thread in another
/// workspace, gone, already ended, not the caller's to close, or a pull
/// request the new thread cannot take) leaves nothing written.
pub async fn create_superseding(
    pool: &PgPool,
    keys: &maidan_types::ContentKeyring,
    new: NewThread,
    footprint: Option<maidan_types::Footprint>,
    attributes: Option<maidan_types::TaskAttributes>,
    priority: Option<i64>,
    supersede: crate::store::Supersede,
) -> Result<crate::store::SupersedingCreate, StoreError> {
    let (footprint, attributes, priority_by) =
        prepare_create(&new, footprint, attributes, priority)?;
    precheck(pool, &new).await?;
    let mut tx = pool.begin().await?;
    let old = supersede.thread_id;
    let found = sqlx::query(
        "SELECT t.state::text AS state, c.workspace_id FROM maidan_threads t
         JOIN maidan_channels c ON c.id = t.channel_id
         WHERE t.id = $1 AND t.tombstoned_at IS NULL
         FOR UPDATE OF t",
    )
    .bind(old.0)
    .fetch_optional(&mut *tx)
    .await?;
    let workspace_id: Uuid =
        sqlx::query_scalar("SELECT workspace_id FROM maidan_channels WHERE id = $1")
            .bind(new.channel_id.0)
            .fetch_one(&mut *tx)
            .await?;
    // Another workspace's thread is refused as a missing one, so the answer
    // says nothing about it.
    let Some(found) = found.filter(|row| row.get::<Uuid, _>("workspace_id") == workspace_id) else {
        return Err(StoreError::InvalidInput(
            "supersedes is not a thread in this workspace".into(),
        ));
    };
    let state: String = found.try_get("state")?;
    if !matches!(state.as_str(), "open" | "in_review") {
        return Err(StoreError::Conflict(format!(
            "only an open or in-review thread can be superseded; {} is {state}",
            old.0
        )));
    }
    let (thread, created) = insert_on(
        &mut tx,
        &new,
        footprint.as_ref(),
        attributes.as_ref(),
        priority_by,
        Some(old),
    )
    .await?;
    let close = maidan_types::CloseAbandoned {
        reason: maidan_types::CloseReason::Superseded,
        duplicate_of: Some(thread.id),
    };
    let (superseded, events) = super::thread_transitions::close_abandoned_in_tx(
        &mut tx,
        keys,
        old,
        supersede.actor_id,
        supersede.maintainer,
        &close,
        supersede.audit,
    )
    .await?;
    tx.commit().await?;
    Ok(crate::store::SupersedingCreate {
        thread,
        created,
        superseded,
        events,
    })
}

/// The read a thread create checks before its transaction: the parent is
/// in the channel. The spawn budget is counted inside the transaction, by
/// [`insert_on`].
pub(crate) async fn precheck(pool: &PgPool, new: &NewThread) -> Result<(), StoreError> {
    validate_parent(pool, new.channel_id, new.parent_thread_id).await?;
    Ok(())
}

/// Insert a validated thread, its footprint, attributes and priority, and
/// its `ThreadCreated` event inside `tx`, so a caller can make the thread
/// part of a larger transaction. Run [`precheck`] first, outside `tx`. The
/// spawn budget is counted here, inside `tx`, so concurrent creates cannot
/// both take a parent's last child slot.
/// `exempt` is a thread this one supersedes in the same transaction, which
/// does not hold the values the workspace keeps unique against it.
pub(crate) async fn insert_on(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    new: &NewThread,
    footprint: Option<&maidan_types::Footprint>,
    attributes: Option<&maidan_types::TaskAttributes>,
    priority_by: Option<(i64, maidan_types::MemberId)>,
    exempt: Option<ThreadId>,
) -> Result<(Thread, StoredEvent), StoreError> {
    enforce_spawn_budget_on(tx, new.channel_id, new.parent_thread_id).await?;
    validate_parent_on(tx, new.channel_id, new.parent_thread_id).await?;
    let id = Uuid::now_v7();
    let row = sqlx::query(
        "INSERT INTO maidan_threads (id, channel_id, parent_thread_id, title, description, created_by)
         VALUES ($1, $2, $3, $4, $5, $6)
         RETURNING id, channel_id, parent_thread_id, title, description, state, created_at, updated_at, tombstoned_at, assignee_id, assignment_expires_at, claim_lease_id, work_started_at, owner_id, created_by",
    )
    .bind(id)
    .bind(new.channel_id.0)
    .bind(new.parent_thread_id.map(|p| p.0))
    .bind(new.title.as_deref())
    .bind(new.description.as_deref())
    .bind(new.created_by.map(|m| m.0))
    .fetch_one(&mut **tx)
    .await?;
    let thread = row_to_thread(&row)?;
    let workspace_id: Uuid =
        sqlx::query_scalar("SELECT workspace_id FROM maidan_channels WHERE id = $1")
            .bind(new.channel_id.0)
            .fetch_one(&mut **tx)
            .await?;
    let event = Event::ThreadCreated {
        occurred_at: Utc::now(),
        workspace_id: WorkspaceId(workspace_id),
        channel_id: new.channel_id,
        thread: thread.clone(),
    };
    if let Some(footprint) = &footprint {
        super::footprints::insert_items_on(tx, thread.id, workspace_id, footprint).await?;
    }
    if let Some(attributes) = &attributes {
        super::thread_attributes::insert_exempting_on(tx, thread.id, attributes, exempt).await?;
    }
    super::thread_attributes::apply_default_engine_on(tx, thread.id).await?;
    // The fingerprint covers the attributes as given: a workspace default
    // engine applies to identical briefs alike.
    super::task_fingerprints::record_on(tx, &thread, &attributes.cloned().unwrap_or_default())
        .await?;
    if let Some((priority, by)) = priority_by {
        sqlx::query(
            "INSERT INTO maidan_thread_priorities (thread_id, priority, set_by, set_at) VALUES ($1, $2, $3, NOW())",
        )
        .bind(thread.id.0)
        .bind(priority)
        .bind(by.0)
        .execute(&mut **tx)
        .await?;
    }
    let stored = events::append_in_tx(tx, &event).await?;
    Ok((thread, stored))
}

pub async fn get(pool: &PgPool, id: ThreadId) -> Result<Thread, StoreError> {
    let row = sqlx::query(&format!(
        "SELECT t.id, t.channel_id, t.parent_thread_id, t.title, t.description, t.state, t.created_at, t.updated_at, t.tombstoned_at, t.assignee_id, t.assignment_expires_at, t.claim_lease_id, t.work_started_at, t.owner_id, t.created_by,
                (t.state IN ('closed', 'archived') AND NOT EXISTS (
                   SELECT 1 FROM maidan_thread_reviews r
                   WHERE r.thread_id = t.id AND r.decision = 'approve' AND r.dismissed_at IS NULL
                 )) AS closed_without_review,{progress}
         FROM maidan_threads t WHERE t.id = $1",
        progress = crate::stall::PROGRESS_COLUMNS,
    ))
    .bind(id.0)
    .fetch_optional(pool)
    .await?
    .ok_or(StoreError::NotFound)?;
    row_to_board_thread(&row)
}

pub async fn list(pool: &PgPool, channel_id: ChannelId) -> Result<Vec<Thread>, StoreError> {
    let rows = sqlx::query(
        "SELECT id, channel_id, parent_thread_id, title, description, state, created_at, updated_at, tombstoned_at, assignee_id, assignment_expires_at, claim_lease_id, work_started_at, owner_id, created_by
         FROM maidan_threads WHERE channel_id = $1 ORDER BY created_at DESC",
    )
    .bind(channel_id.0)
    .fetch_all(pool)
    .await?;
    rows.iter().map(row_to_thread).collect()
}

/// Seconds an acknowledged claim worked up to `ended`. `None` when the claim
/// was never acknowledged: that charges nothing.
fn worked_secs(started: Option<DateTime<Utc>>, ended: DateTime<Utc>) -> Option<i64> {
    started.map(|start| (ended - start).num_seconds().max(0))
}

/// Charge the claim this thread still holds, from its acknowledgement to the
/// app clock (the same clock that stamps acknowledgement and deadlines), before a write clears that claim. Locks the row. An
/// unacknowledged claim is charged nothing. `NotFound` when the thread is gone.
pub(crate) async fn charge_open_claim_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    thread_id: ThreadId,
) -> Result<(), StoreError> {
    let row = sqlx::query("SELECT work_started_at FROM maidan_threads WHERE id = $1 FOR UPDATE")
        .bind(thread_id.0)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(StoreError::NotFound)?;
    let worked = worked_secs(row.get("work_started_at"), crate::clock::db_now());
    budget::charge_wall_in_tx(tx, thread_id, worked).await?;
    Ok(())
}

/// Release every live claim `member_id` holds, charging each acknowledged
/// claim's worked time in this transaction first. Closed and archived threads
/// are left alone: closing one already ended its claim. Returns how many
/// claims were released.
pub(crate) async fn release_member_claims_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    member_id: MemberId,
) -> Result<u64, StoreError> {
    let rows = sqlx::query(
        "SELECT id, work_started_at
         FROM maidan_threads
         WHERE assignee_id = $1 AND tombstoned_at IS NULL
           AND state NOT IN ('closed', 'archived')
         FOR UPDATE",
    )
    .bind(member_id.0)
    .fetch_all(&mut **tx)
    .await?;
    let ended = crate::clock::db_now();
    for row in &rows {
        let worked = worked_secs(row.get("work_started_at"), ended);
        budget::charge_wall_in_tx(tx, ThreadId(row.get("id")), worked).await?;
    }
    let released = sqlx::query(
        "UPDATE maidan_threads
         SET assignee_id = NULL, assignment_expires_at = NULL, claim_lease_id = NULL,
             claimed_at = NULL, work_started_at = NULL, updated_at = $2
         WHERE assignee_id = $1 AND tombstoned_at IS NULL
           AND state NOT IN ('closed', 'archived')",
    )
    .bind(member_id.0)
    .bind(chrono::Utc::now())
    .execute(&mut **tx)
    .await?
    .rows_affected();
    Ok(released)
}

/// Clear a thread's claim after charging the time it worked.
async fn clear_assignee_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    thread_id: ThreadId,
) -> Result<Thread, StoreError> {
    charge_open_claim_in_tx(tx, thread_id).await?;
    let row = sqlx::query(
        "UPDATE maidan_threads SET assignee_id = NULL, assignment_expires_at = NULL, claim_lease_id = NULL, claimed_at = NULL, work_started_at = NULL, updated_at = $2
         WHERE id = $1
         RETURNING id, channel_id, parent_thread_id, title, description, state, created_at, updated_at, tombstoned_at, assignee_id, assignment_expires_at, claim_lease_id, work_started_at, owner_id, created_by",
    )
    .bind(thread_id.0)
    .bind(chrono::Utc::now())
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(StoreError::NotFound)?;
    row_to_thread(&row)
}

/// Release the fenced claim, charging its worked time and dropping the status
/// the holder declared, in the same transaction. The lease must be live at
/// `lease_clock`, as `renew_claim` reads it: a lease that lapsed is lost
/// even before the reaper frees it. `NotFound` when the fence finds no row.
async fn release_fenced_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    thread_id: ThreadId,
    member_id: MemberId,
    lease_id: ClaimLeaseId,
    lease_clock: DateTime<Utc>,
) -> Result<Thread, StoreError> {
    // The deadline is read under the row lock, so the update below writes
    // the row this check passed.
    let row = sqlx::query(
        "SELECT work_started_at FROM maidan_threads
         WHERE id = $1 AND assignee_id = $2 AND claim_lease_id = $3 AND tombstoned_at IS NULL
           AND (assignment_expires_at IS NULL OR assignment_expires_at >= $4)
         FOR UPDATE",
    )
    .bind(thread_id.0)
    .bind(member_id.0)
    .bind(lease_id.0)
    .bind(lease_clock)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(StoreError::NotFound)?;
    let worked = worked_secs(row.get("work_started_at"), crate::clock::db_now());
    budget::charge_wall_in_tx(tx, thread_id, worked).await?;
    let row = sqlx::query(
        "UPDATE maidan_threads SET assignee_id = NULL, assignment_expires_at = NULL, claim_lease_id = NULL, claimed_at = NULL, work_started_at = NULL, updated_at = $4
         WHERE id = $1 AND assignee_id = $2 AND claim_lease_id = $3 AND tombstoned_at IS NULL
         RETURNING id, channel_id, parent_thread_id, title, description, state, created_at, updated_at, tombstoned_at, assignee_id, assignment_expires_at, claim_lease_id, work_started_at, owner_id, created_by",
    )
    .bind(thread_id.0)
    .bind(member_id.0)
    .bind(lease_id.0)
    .bind(chrono::Utc::now())
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(StoreError::NotFound)?;
    super::status::clear_departed_in_tx(tx, thread_id, member_id).await?;
    row_to_thread(&row)
}

/// Set the assignee unconditionally (assign / handoff). `NotFound` if absent or
/// tombstoned — claiming dead work is a bug.
pub async fn assign(
    pool: &PgPool,
    thread_id: ThreadId,
    assignee_id: MemberId,
) -> Result<Thread, StoreError> {
    let lease = ClaimLeaseId::new();
    // In a transaction only so the worker record commits with the assignment.
    // This variant emits no event, so it does not pass through
    // `append_assignment_event` where the other paths record.
    let mut tx = pool.begin().await?;
    super::review_family::refuse_same_family_in_tx(&mut tx, thread_id, assignee_id).await?;
    super::reviews::refuse_held_claim(&mut tx, thread_id).await?;
    // A reassignment ends the claim it replaces. Charge that claim before the
    // write clears its working clock; a thread that was free charges nothing.
    charge_open_claim_in_tx(&mut tx, thread_id).await?;
    let row = sqlx::query(&format!(
        "UPDATE maidan_threads SET assignee_id = $1, assignment_expires_at = NULL, claim_lease_id = $3, claimed_at = $4, work_started_at = NULL, updated_at = $4
         WHERE id = $2 AND tombstoned_at IS NULL AND EXISTS (SELECT 1 FROM maidan_members m JOIN maidan_channels c ON c.workspace_id = m.workspace_id WHERE m.id = $1 AND c.id = maidan_threads.channel_id) {same}
         RETURNING id, channel_id, parent_thread_id, title, description, state, created_at, updated_at, tombstoned_at, assignee_id, assignment_expires_at, claim_lease_id, work_started_at, owner_id, created_by",
        same = crate::review_family::not_same_family("$1"),
    ))
    .bind(assignee_id.0)
    .bind(thread_id.0)
    .bind(lease.0)
    .bind(crate::clock::db_now())
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(StoreError::NotFound)?;
    thread_workers::record_in_tx(&mut tx, thread_id, assignee_id).await?;
    tx.commit().await?;
    row_to_thread(&row)
}

/// Assign a thread and append its `ThreadAssignmentChanged` event in one
/// transaction. The previous assignee is captured in the same tx.
pub async fn assign_with_event(
    pool: &PgPool,
    thread_id: ThreadId,
    assignee_id: MemberId,
    actor_id: MemberId,
    note: Option<String>,
) -> Result<(Thread, StoredEvent), StoreError> {
    let mut tx = pool.begin().await?;
    super::review_family::refuse_same_family_in_tx(&mut tx, thread_id, assignee_id).await?;
    super::reviews::refuse_held_claim(&mut tx, thread_id).await?;
    let previous = sqlx::query(
        "SELECT assignee_id FROM maidan_threads WHERE id = $1 AND tombstoned_at IS NULL",
    )
    .bind(thread_id.0)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(StoreError::NotFound)?
    .get::<Option<Uuid>, _>("assignee_id")
    .map(MemberId);
    charge_open_claim_in_tx(&mut tx, thread_id).await?;
    let lease = ClaimLeaseId::new();
    let row = sqlx::query(&format!(
        "UPDATE maidan_threads SET assignee_id = $1, assignment_expires_at = NULL, claim_lease_id = $3, claimed_at = $4, work_started_at = NULL, updated_at = $4
         WHERE id = $2 AND tombstoned_at IS NULL AND EXISTS (SELECT 1 FROM maidan_members m JOIN maidan_channels c ON c.workspace_id = m.workspace_id WHERE m.id = $1 AND c.id = maidan_threads.channel_id) {same}
         RETURNING id, channel_id, parent_thread_id, title, description, state, created_at, updated_at, tombstoned_at, assignee_id, assignment_expires_at, claim_lease_id, work_started_at, owner_id, created_by",
        same = crate::review_family::not_same_family("$1"),
    ))
    .bind(assignee_id.0)
    .bind(thread_id.0)
    .bind(lease.0)
    .bind(crate::clock::db_now())
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(StoreError::NotFound)?;
    let thread = row_to_thread(&row)?;
    let stored = append_assignment_event(&mut tx, &thread, actor_id, previous, note).await?;
    tx.commit().await?;
    Ok((thread, stored))
}

/// A parent thread's child threads, collapsed with a live message count each.
/// Oldest first; tombstoned children excluded.
pub async fn child_summaries(
    pool: &PgPool,
    parent_id: ThreadId,
) -> Result<Vec<ChildThreadSummary>, StoreError> {
    let rows = sqlx::query(
        "SELECT t.id, t.channel_id, t.parent_thread_id, t.title, t.description, t.state, t.created_at, t.updated_at, t.tombstoned_at, t.assignee_id, t.assignment_expires_at, t.claim_lease_id, t.work_started_at, t.owner_id, t.created_by,
                (SELECT COUNT(*) FROM maidan_messages m WHERE m.thread_id = t.id AND m.tombstoned_at IS NULL) AS message_count
         FROM maidan_threads t
         WHERE t.parent_thread_id = $1 AND t.tombstoned_at IS NULL
         ORDER BY t.created_at ASC, t.id ASC",
    )
    .bind(parent_id.0)
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| {
            Ok(ChildThreadSummary {
                thread: row_to_thread(row)?,
                message_count: row.get::<i64, _>("message_count"),
            })
        })
        .collect()
}

/// A channel's threads ordered by last activity: most-recently bumped first,
/// tombstoned excluded, capped at `limit`. The bump-to-top read — a post
/// touches `updated_at`, floating its thread here. Distinct from the
/// keyset-paginated, creation-ordered `page_for_channel` (whose stable sort key
/// this mutable ordering would break).
pub async fn list_recently_active(
    pool: &PgPool,
    channel_id: ChannelId,
    limit: i64,
) -> Result<Vec<Thread>, StoreError> {
    let rows = sqlx::query(
        "SELECT id, channel_id, parent_thread_id, title, description, state, created_at, updated_at, tombstoned_at, assignee_id, assignment_expires_at, claim_lease_id, work_started_at, owner_id, created_by
         FROM maidan_threads
         WHERE channel_id = $1 AND tombstoned_at IS NULL
         ORDER BY updated_at DESC, id DESC
         LIMIT $2",
    )
    .bind(channel_id.0)
    .bind(limit)
    .fetch_all(pool)
    .await?;
    rows.iter().map(row_to_thread).collect()
}

/// Set (or clear) the durable owner. `NotFound` if absent or tombstoned.
/// Touches only `owner_id` — orthogonal to the claim axis.
pub async fn set_owner(
    pool: &PgPool,
    thread_id: ThreadId,
    owner_id: Option<MemberId>,
) -> Result<Thread, StoreError> {
    let row = sqlx::query(
        "UPDATE maidan_threads SET owner_id = $1, updated_at = NOW()
         WHERE id = $2 AND tombstoned_at IS NULL
           AND ($1::uuid IS NULL OR EXISTS (SELECT 1 FROM maidan_members m JOIN maidan_channels c ON c.workspace_id = m.workspace_id WHERE m.id = $1 AND c.id = maidan_threads.channel_id))
         RETURNING id, channel_id, parent_thread_id, title, description, state, created_at, updated_at, tombstoned_at, assignee_id, assignment_expires_at, claim_lease_id, work_started_at, owner_id, created_by",
    )
    .bind(owner_id.map(|o| o.0))
    .bind(thread_id.0)
    .fetch_optional(pool)
    .await?
    .ok_or(StoreError::NotFound)?;
    row_to_thread(&row)
}

/// Rename a thread. `NotFound` if absent or tombstoned. Touches only `title` —
/// a rename is metadata, not activity, so it does not bump `updated_at` (the
/// activity-sort key).
pub async fn set_title(
    pool: &PgPool,
    thread_id: ThreadId,
    title: Option<String>,
) -> Result<Thread, StoreError> {
    let row = sqlx::query(
        "UPDATE maidan_threads SET title = $1
         WHERE id = $2 AND tombstoned_at IS NULL
         RETURNING id, channel_id, parent_thread_id, title, description, state, created_at, updated_at, tombstoned_at, assignee_id, assignment_expires_at, claim_lease_id, work_started_at, owner_id, created_by",
    )
    .bind(title)
    .bind(thread_id.0)
    .fetch_optional(pool)
    .await?
    .ok_or(StoreError::NotFound)?;
    row_to_thread(&row)
}

/// Clear the assignee. `NotFound` if absent.
pub async fn unassign(pool: &PgPool, thread_id: ThreadId) -> Result<Thread, StoreError> {
    let mut tx = pool.begin().await?;
    let thread = clear_assignee_in_tx(&mut tx, thread_id).await?;
    tx.commit().await?;
    Ok(thread)
}

/// Clear the assignee and append its `ThreadAssignmentChanged` event in one
/// transaction. No handoff note.
pub async fn unassign_with_event(
    pool: &PgPool,
    thread_id: ThreadId,
    actor_id: MemberId,
) -> Result<(Thread, StoredEvent), StoreError> {
    let mut tx = pool.begin().await?;
    let previous = sqlx::query("SELECT assignee_id FROM maidan_threads WHERE id = $1")
        .bind(thread_id.0)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(StoreError::NotFound)?
        .get::<Option<Uuid>, _>("assignee_id")
        .map(MemberId);
    let thread = clear_assignee_in_tx(&mut tx, thread_id).await?;
    let stored = append_assignment_event(&mut tx, &thread, actor_id, previous, None).await?;
    tx.commit().await?;
    Ok((thread, stored))
}

/// Build + append a `ThreadAssignmentChanged` event on a caller-supplied tx.
/// Shared by the assignment `*_with_event` mutations.
async fn append_assignment_event(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    thread: &Thread,
    actor_id: MemberId,
    previous_assignee_id: Option<MemberId>,
    note: Option<String>,
) -> Result<StoredEvent, StoreError> {
    // Every path that hands a thread to someone comes through here, so this is
    // where the durable worker record is written — beside the event rather than
    // at each of the three call sites, because a separation-of-duties control
    // that one call site can forget is not a control. On the caller's tx: a
    // ledger row lost while the assignment commits fails *open*, letting the
    // worker approve their own work.
    if let Some(assignee) = thread.assignee_id {
        thread_workers::record_in_tx(tx, thread.id, assignee).await?;
    }
    let (workspace_id, channel_id) = events::thread_scope_in_tx(tx, thread.id).await?;
    let event = Event::ThreadAssignmentChanged {
        occurred_at: Utc::now(),
        workspace_id,
        channel_id,
        thread_id: thread.id,
        actor_id,
        previous_assignee_id,
        assignee_id: thread.assignee_id,
        note,
        thread: thread.clone(),
    };
    events::append_in_tx(tx, &event).await
}

/// Build + append a `ClaimExpired` event on a caller-supplied tx: the previous
/// holder `expired_member`'s lease lapsed and the thread was reclaimed. Emitted
/// alongside the reclaim's `ThreadAssignmentChanged`.
async fn append_claim_expired_event(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    thread: &Thread,
    expired_member: MemberId,
) -> Result<StoredEvent, StoreError> {
    let (workspace_id, channel_id) = events::thread_scope_in_tx(tx, thread.id).await?;
    let event = Event::ClaimExpired {
        occurred_at: Utc::now(),
        workspace_id,
        channel_id,
        thread_id: thread.id,
        member_id: expired_member,
        thread: thread.clone(),
    };
    events::append_in_tx(tx, &event).await
}

/// End a claim whose lease lapsed, on the caller's transaction, after the write
/// that took the thread off `holder`: charge the time the claim worked to the
/// thread's wall budget, then report it. The claim worked from the holder's
/// acknowledgement to its lease `deadline`, when it stopped being theirs; one
/// never acknowledged had no working clock and is charged nothing, as a usage
/// report never counts one. Over budget after the charge, the claim fails as a
/// report would have failed it (`ClaimFailed` and a DLQ entry); otherwise it
/// expired (`ClaimExpired`). The caller's write clears the holder, so a lapse
/// is charged once, whichever of the reaper and `claim_next` frees it. The
/// status the holder declared goes with the claim.
async fn end_lapsed_claim_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    thread: &Thread,
    holder: MemberId,
    deadline: DateTime<Utc>,
    work_started_at: Option<DateTime<Utc>>,
) -> Result<StoredEvent, StoreError> {
    super::status::clear_departed_in_tx(tx, thread.id, holder).await?;
    super::failed_claims::count_in_tx(tx, thread.id).await?;
    let worked = work_started_at.map(|started| (deadline - started).num_seconds().max(0));
    let charged = budget::charge_wall_in_tx(tx, thread.id, worked).await?;
    match charged.and_then(|b| b.exceeded(None).map(|reason| (b, reason))) {
        Some((charged, reason)) => {
            let (workspace_id, channel_id) = events::thread_scope_in_tx(tx, thread.id).await?;
            budget::fail_claim_in_tx(
                tx,
                workspace_id,
                channel_id,
                thread.clone(),
                holder,
                reason,
                &charged,
            )
            .await
        }
        None => append_claim_expired_event(tx, thread, holder).await,
    }
}

/// The holder, deadline and working clock a claim had before an update took
/// it over, read from the columns a claim or reap query returns beside the
/// thread (`prev_assignee`, `prev_deadline`, `prev_started`). `None` when the
/// thread was unassigned.
fn lapsed_claim(
    row: &sqlx::postgres::PgRow,
) -> Option<(MemberId, DateTime<Utc>, Option<DateTime<Utc>>)> {
    let holder = row.get::<Option<Uuid>, _>("prev_assignee").map(MemberId)?;
    let deadline = row.get::<Option<DateTime<Utc>>, _>("prev_deadline")?;
    Some((holder, deadline, row.get("prev_started")))
}

/// Refuse an explicit claim of a thread that is closed or archived
/// ([`StoreError::Ended`]) or gone ([`StoreError::Gone`]); `NotFound` when it
/// does not exist. The row is locked first, in the claim's transaction, so a
/// close cannot commit between this read and the claim's update. A closed
/// thread is not always parked (a close as abandoned is not), so the park
/// check alone let one be claimed.
async fn refuse_ended_claim_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    thread_id: ThreadId,
) -> Result<(), StoreError> {
    let row = sqlx::query(
        "SELECT state, tombstoned_at IS NOT NULL AS gone FROM maidan_threads
         WHERE id = $1 FOR UPDATE",
    )
    .bind(thread_id.0)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(StoreError::NotFound)?;
    crate::thread_liveness::refuse_ended_column(
        thread_id,
        row.get::<&str, _>("state"),
        row.get("gone"),
        "a claim",
    )
}

/// Atomic compare-and-set claim: the `assignee_id IS NULL` predicate + row lock
/// guarantees only one concurrent claimer wins. A `None` result means the row
/// was already assigned (or absent) — disambiguate with a follow-up read.
pub async fn claim(
    pool: &PgPool,
    thread_id: ThreadId,
    member_id: MemberId,
) -> Result<ThreadClaimResult, StoreError> {
    let lease = ClaimLeaseId::new();
    // See `assign`: the transaction exists so the worker record commits with
    // the claim. Only a *winning* claim records — a losing compare-and-set
    // never held the thread.
    let mut tx = pool.begin().await?;
    let held_back = super::members::lock_capacity_hold_in_tx(&mut tx, member_id, true).await?;
    refuse_ended_claim_in_tx(&mut tx, thread_id).await?;
    super::review_family::refuse_same_family_in_tx(&mut tx, thread_id, member_id).await?;
    super::reviews::refuse_held_claim(&mut tx, thread_id).await?;
    let row = sqlx::query(&format!(
        "UPDATE maidan_threads SET assignee_id = $1, assignment_expires_at = NULL, claim_lease_id = $3, claimed_at = $4, work_started_at = NULL, updated_at = $4
         WHERE id = $2 AND assignee_id IS NULL AND tombstoned_at IS NULL {same}
         RETURNING id, channel_id, parent_thread_id, title, description, state, created_at, updated_at, tombstoned_at, assignee_id, assignment_expires_at, claim_lease_id, work_started_at, owner_id, created_by",
        same = crate::review_family::not_same_family("$1"),
    ))
    .bind(member_id.0)
    .bind(thread_id.0)
    .bind(lease.0)
    .bind(crate::clock::db_now())
    .fetch_optional(&mut *tx)
    .await?;
    match row {
        Some(row) => {
            // The claim would win: refuse it as a duplicate under the row
            // lock it holds, so a concurrent release cannot open a gap (#1580).
            // Returning drops `tx`, rolling the claim back.
            super::task_fingerprints::refuse_duplicate_claim_on(&mut tx, thread_id).await?;
            thread_workers::record_in_tx(&mut tx, thread_id, member_id).await?;
            if held_back {
                super::members::end_capacity_hold_in_tx(&mut tx, member_id).await?;
            }
            tx.commit().await?;
            Ok(ThreadClaimResult {
                thread: row_to_thread(&row)?,
                claimed: true,
            })
        }
        None => {
            tx.commit().await?;
            Ok(ThreadClaimResult {
                thread: get(pool, thread_id).await?,
                claimed: false,
            })
        }
    }
}

/// Atomic claim + its `ThreadAssignmentChanged` event in one tx. Conditional:
/// the event is appended **only** when the CAS actually claimed.
/// `previous_assignee_id` is `None` (plain claim guards on unassigned).
pub async fn claim_with_event(
    pool: &PgPool,
    thread_id: ThreadId,
    member_id: MemberId,
) -> Result<(ThreadClaimResult, Option<StoredEvent>), StoreError> {
    let mut tx = pool.begin().await?;
    let held_back = super::members::lock_capacity_hold_in_tx(&mut tx, member_id, true).await?;
    refuse_ended_claim_in_tx(&mut tx, thread_id).await?;
    super::review_family::refuse_same_family_in_tx(&mut tx, thread_id, member_id).await?;
    super::reviews::refuse_held_claim(&mut tx, thread_id).await?;
    let lease = ClaimLeaseId::new();
    let row = sqlx::query(&format!(
        "UPDATE maidan_threads SET assignee_id = $1, assignment_expires_at = NULL, claim_lease_id = $3, claimed_at = $4, work_started_at = NULL, updated_at = $4
         WHERE id = $2 AND assignee_id IS NULL AND tombstoned_at IS NULL {same}
         RETURNING id, channel_id, parent_thread_id, title, description, state, created_at, updated_at, tombstoned_at, assignee_id, assignment_expires_at, claim_lease_id, work_started_at, owner_id, created_by",
        same = crate::review_family::not_same_family("$1"),
    ))
    .bind(member_id.0)
    .bind(thread_id.0)
    .bind(lease.0)
    .bind(crate::clock::db_now())
    .fetch_optional(&mut *tx)
    .await?;
    match row {
        Some(row) => {
            // The claim would win: refuse it as a duplicate under the row
            // lock it holds, so a concurrent release cannot open a gap (#1580).
            // Returning drops `tx`, rolling the claim back.
            super::task_fingerprints::refuse_duplicate_claim_on(&mut tx, thread_id).await?;
            if held_back {
                super::members::end_capacity_hold_in_tx(&mut tx, member_id).await?;
            }
            let thread = row_to_thread(&row)?;
            let stored = append_assignment_event(&mut tx, &thread, member_id, None, None).await?;
            tx.commit().await?;
            Ok((
                ThreadClaimResult {
                    thread,
                    claimed: true,
                },
                Some(stored),
            ))
        }
        None => {
            tx.commit().await?;
            let thread = get(pool, thread_id).await?;
            Ok((
                ThreadClaimResult {
                    thread,
                    claimed: false,
                },
                None,
            ))
        }
    }
}

/// Threads in `workspace_id` currently assigned to `member_id` — an agent's
/// work queue. Live threads only, oldest first. Uses `idx_threads_assignee`.
pub async fn list_assigned(
    pool: &PgPool,
    workspace_id: WorkspaceId,
    member_id: MemberId,
) -> Result<Vec<Thread>, StoreError> {
    let rows = sqlx::query(
        "SELECT t.id, t.channel_id, t.parent_thread_id, t.title, t.description, t.state,
                t.created_at, t.updated_at, t.tombstoned_at, t.assignee_id, t.assignment_expires_at, t.claim_lease_id, t.work_started_at, t.owner_id, t.created_by
         FROM maidan_threads t
         JOIN maidan_channels c ON c.id = t.channel_id
         WHERE c.workspace_id = $1 AND t.assignee_id = $2 AND t.tombstoned_at IS NULL
         ORDER BY t.created_at ASC, t.id ASC",
    )
    .bind(workspace_id.0)
    .bind(member_id.0)
    .fetch_all(pool)
    .await?;
    rows.iter().map(row_to_thread).collect()
}

/// Threads under review in `workspace_id` that name `member_id` as a reviewer
/// and do not have that member's approval yet: the reviews waiting on them,
/// oldest first.
pub async fn list_review_requests(
    pool: &PgPool,
    workspace_id: WorkspaceId,
    member_id: MemberId,
) -> Result<Vec<Thread>, StoreError> {
    let rows = sqlx::query(
        "SELECT t.id, t.channel_id, t.parent_thread_id, t.title, t.description, t.state,
                t.created_at, COALESCE(
                    (SELECT MAX(tt.occurred_at) FROM maidan_thread_transitions tt
                     WHERE tt.thread_id = t.id AND tt.to_state = 'in_review'),
                    t.updated_at) AS updated_at, t.tombstoned_at, t.assignee_id, t.assignment_expires_at, t.claim_lease_id, t.work_started_at, t.owner_id, t.created_by
         FROM maidan_threads t
         JOIN maidan_channels c ON c.id = t.channel_id
         -- review_since: when the thread last entered review, not updated_at,
         -- which a claim renewal or a rename bumps. row_to_thread reads it as
         -- updated_at, so the inbox ages the request from when review began.
         JOIN maidan_thread_reviewers rv ON rv.thread_id = t.id AND rv.member_id = $1
         WHERE c.workspace_id = $2 AND t.state = 'in_review' AND t.tombstoned_at IS NULL
           AND NOT EXISTS (
             SELECT 1 FROM maidan_thread_reviews r
             WHERE r.thread_id = t.id AND r.reviewer_id = $1 AND r.decision = 'approve'
               AND r.dismissed_at IS NULL
           )
         -- Oldest review first, by when the thread last entered review: a claim
         -- renewal or other touch bumps updated_at but not its place in line.
         ORDER BY COALESCE(
                    (SELECT MAX(tt.occurred_at) FROM maidan_thread_transitions tt
                     WHERE tt.thread_id = t.id AND tt.to_state = 'in_review'),
                    t.updated_at) ASC, t.id ASC",
    )
    .bind(member_id.0)
    .bind(workspace_id.0)
    .fetch_all(pool)
    .await?;
    rows.iter().map(row_to_thread).collect()
}

/// Threads under review in `workspace_id` with no named reviewer: the ones
/// `member_id` owns, and, when `include_ownerless`, the ones nobody owns.
/// Oldest first, by when the thread last entered review.
pub async fn list_unassigned_reviews(
    pool: &PgPool,
    workspace_id: WorkspaceId,
    member_id: MemberId,
    include_ownerless: bool,
) -> Result<Vec<Thread>, StoreError> {
    let rows = sqlx::query(
        "SELECT t.id, t.channel_id, t.parent_thread_id, t.title, t.description, t.state,
                t.created_at, COALESCE(
                    (SELECT MAX(tt.occurred_at) FROM maidan_thread_transitions tt
                     WHERE tt.thread_id = t.id AND tt.to_state = 'in_review'),
                    t.updated_at) AS updated_at, t.tombstoned_at, t.assignee_id, t.assignment_expires_at, t.claim_lease_id, t.work_started_at, t.owner_id, t.created_by
         FROM maidan_threads t
         JOIN maidan_channels c ON c.id = t.channel_id
         WHERE c.workspace_id = $1 AND t.state = 'in_review' AND t.tombstoned_at IS NULL
           AND NOT EXISTS (SELECT 1 FROM maidan_thread_reviewers rv WHERE rv.thread_id = t.id)
           AND (t.owner_id = $2 OR ($3 AND t.owner_id IS NULL))
           -- An approval this member already gave answers it for them.
           AND NOT EXISTS (
             SELECT 1 FROM maidan_thread_reviews r
             WHERE r.thread_id = t.id AND r.reviewer_id = $2 AND r.decision = 'approve'
               AND r.dismissed_at IS NULL
           )
         ORDER BY COALESCE(
                    (SELECT MAX(tt.occurred_at) FROM maidan_thread_transitions tt
                     WHERE tt.thread_id = t.id AND tt.to_state = 'in_review'),
                    t.updated_at) ASC, t.id ASC",
    )
    .bind(workspace_id.0)
    .bind(member_id.0)
    .bind(include_ownerless)
    .fetch_all(pool)
    .await?;
    rows.iter().map(row_to_thread).collect()
}

/// A thread `claim_next` took, with the claim it took over when that claim's
/// lease had lapsed (see [`lapsed_claim`]).
type Claimed = (
    Thread,
    Option<(MemberId, DateTime<Utc>, Option<DateTime<Utc>>)>,
);

/// Claim the thread `claim_next` would give `member_id` in `scope`, on the
/// caller's transaction. `FOR UPDATE SKIP LOCKED` is the canonical concurrent
/// work-queue pattern: parallel claimers skip each other's locked candidate
/// and each gets a distinct thread. Shared by both `claim_next` variants and
/// both scopes so they take the same thread.
#[allow(clippy::too_many_arguments)]
async fn claim_next_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    grace: &ClaimGrace,
    scope: ClaimScope,
    member_id: MemberId,
    lease_secs: Option<i64>,
    repo: Option<&str>,
    engine: Option<maidan_types::TaskEngine>,
    lane: Option<maidan_types::TaskLane>,
    kind: Option<maidan_types::TaskKind>,
) -> Result<Option<Claimed>, StoreError> {
    // Before the candidate is read, so it reads every claim committed ahead.
    super::footprints::lock_for_claim(tx, scope).await?;
    // One microsecond reading for the lease window and for both claim stamps.
    // See `crate::clock`.
    let now = crate::clock::db_now();
    let expires = lease_secs.map(|s| now + chrono::Duration::seconds(s));
    let candidate = claim_next::candidate_select(
        scope,
        "cand.id, cand.assignee_id AS prev_assignee,
         cand.assignment_expires_at AS prev_deadline, cand.work_started_at AS prev_started",
        &ClaimSql {
            member: "$1",
            scope: "$2",
            dm_channel: "$5",
            repo: "$6::text",
            engine: "$7::text",
            kind: "$13::text",
            lane: "$8::text",
            requeued_after_result: REQUEUED_AFTER_RESULT,
            // A lease lapsed when its deadline is before the lease clock: `now`,
            // or during the boot grace a time before every deadline.
            now: "$12::timestamptz",
            // A thread's `created_at` is the database's clock, so its age reads
            // the database clock too: the app clock (`$11`) can drift from it.
            // The statement's time, not the transaction's, since the claim may
            // wait on the claim lock first.
            hours_waiting:
                "FLOOR(EXTRACT(EPOCH FROM (statement_timestamp() - cand.created_at)) / 3600)",
            lapsed_worked_secs: LAPSED_WORKED_SECS,
            warm_hold_since: "$9::timestamptz",
            warm_ttl_since: "$10::timestamptz",
            later_than: "{col} > {t}",
            clock: "$11::timestamptz",
        },
    );
    // The CTE captures the candidate's PRE-update claim (`prev_*`) so a
    // takeover of a lapsed lease can end the dead holder's claim, charged.
    let row = sqlx::query(&format!(
        "WITH next AS ({candidate} FOR UPDATE OF cand SKIP LOCKED)
         UPDATE maidan_threads t SET assignee_id = $1, assignment_expires_at = $3, claim_lease_id = $4, claimed_at = $11, work_started_at = NULL, updated_at = $11
         FROM next WHERE t.id = next.id
         RETURNING t.id, t.channel_id, t.parent_thread_id, t.title, t.description, t.state, t.created_at, t.updated_at, t.tombstoned_at, t.assignee_id, t.assignment_expires_at, t.claim_lease_id, t.work_started_at, t.owner_id, t.created_by, next.prev_assignee, next.prev_deadline, next.prev_started"
    ))
    .bind(member_id.0)
    .bind(scope.id())
    .bind(expires)
    .bind(ClaimLeaseId::new().0)
    .bind(DM_CHANNEL_NAME)
    .bind(repo)
    .bind(engine.map(|engine| engine.as_str()))
    .bind(lane.map(|lane| lane.as_str()))
    .bind(now - chrono::Duration::seconds(claim_next::WARM_HOLD_SECS))
    .bind(now - chrono::Duration::seconds(claim_next::WARM_TTL_SECS))
    .bind(now)
    .bind(grace.lease_clock(now))
    .bind(kind.map(|kind| kind.as_str()))
    .fetch_optional(&mut **tx)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let claimed = (row_to_thread(&row)?, lapsed_claim(&row));
    // The candidate read ran in a snapshot taken before the row lock, so an
    // author family committed in between went unseen; read it again now.
    super::review_family::refuse_same_family_in_tx(tx, claimed.0.id, member_id).await?;
    Ok(Some(claimed))
}

/// Atomically claim the oldest unassigned live thread in `channel_id` for
/// `member_id`. `None` when there is no unassigned work.
pub async fn claim_next(
    pool: &PgPool,
    grace: &ClaimGrace,
    channel_id: ChannelId,
    member_id: MemberId,
    lease_secs: Option<i64>,
    engine: Option<maidan_types::TaskEngine>,
) -> Result<Option<Thread>, StoreError> {
    // Claimable = unassigned OR the lease has expired (dead-agent recovery).
    // The explicit transaction exists so the worker record commits with the
    // claim — and it does not weaken SKIP LOCKED, which already ran inside an
    // implicit transaction of its own.
    let mut tx = pool.begin().await?;
    let Some((thread, lapsed)) = claim_next_in_tx(
        &mut tx,
        grace,
        ClaimScope::Channel(channel_id),
        member_id,
        lease_secs,
        None,
        engine,
        None,
        None,
    )
    .await?
    else {
        tx.commit().await?;
        return Ok(None);
    };
    thread_workers::record_in_tx(&mut tx, thread.id, member_id).await?;
    // A takeover of a lapsed lease ends that claim here, charged as the reaper
    // would charge it; this variant returns no events, but the log still
    // records the end.
    if let Some((holder, deadline, started)) = lapsed {
        end_lapsed_claim_in_tx(&mut tx, &thread, holder, deadline, started).await?;
    }
    tx.commit().await?;
    Ok(Some(thread))
}

/// The placeholders the queue counts bind on Postgres: `$1` the scope, `$2` the
/// reader, `$3` the DM channel name, `$4` the repo, `$5` the engine, `$6` the
/// app clock, as `claim_next` binds it, so `ready` matches its claimability
/// predicate exactly (#1605), `$7` the kind, and `$8`, bound only for a count
/// read as a claimer, the wall clock its backoffs are read against.
const QUEUE_SQL: QueueSql<'static> = QueueSql {
    scope: "$1",
    reader: "$2::uuid",
    dm_channel: "$3",
    now: "$6::timestamptz",
    repo: "$4::text",
    engine: "$5::text",
    kind: "$7::text",
    lapsed_worked_secs: LAPSED_WORKED_SECS,
    requeued_after_result: REQUEUED_AFTER_RESULT,
    later_than: "{col} > {t}",
    clock: "$8::timestamptz",
};

/// Seconds a lapsed claim on `cand` worked, for [`crate::claimability`].
pub(crate) const LAPSED_WORKED_SECS: &str = "CASE WHEN cand.assignee_id IS NOT NULL AND cand.work_started_at IS NOT NULL AND cand.assignment_expires_at IS NOT NULL THEN GREATEST(0, FLOOR(EXTRACT(EPOCH FROM (cand.assignment_expires_at - cand.work_started_at)))::bigint) ELSE 0 END";
/// [`crate::claimability::ThreadSql::requeued_after_result`].
pub(crate) const REQUEUED_AFTER_RESULT: &str = "tr.occurred_at >= r.produced_at";

/// Task-queue depth for a channel or a workspace — see
/// [`queue_counts`](crate::queue_counts).
pub async fn queue_depth(
    pool: &PgPool,
    grace: &ClaimGrace,
    scope: QueueScope,
    readable_by: MemberId,
    repo: Option<&str>,
    engine: Option<maidan_types::TaskEngine>,
    kind: Option<maidan_types::TaskKind>,
    as_claimer: bool,
) -> Result<QueueDepth, StoreError> {
    let sql = queue_counts::queue_depth_select(scope, &QUEUE_SQL, as_claimer);
    let now = chrono::Utc::now();
    let query = sqlx::query(&sql)
        .bind(scope.id())
        .bind(readable_by.0)
        .bind(DM_CHANNEL_NAME)
        .bind(repo)
        .bind(engine.map(|engine| engine.as_str()))
        .bind(grace.lease_clock(now))
        .bind(kind.map(|kind| kind.as_str()));
    // Postgres refuses a bind the statement never names.
    let query = if as_claimer { query.bind(now) } else { query };
    let row = query.fetch_one(pool).await?;
    Ok(QueueDepth {
        open: row.get::<i64, _>("open_count"),
        ready: row.get::<i64, _>("ready_count"),
        assigned: row.get::<i64, _>("assigned_count"),
        blocked: row.get::<i64, _>("blocked_count"),
        unclaimable: row.get::<i64, _>("unclaimable_count"),
    })
}

/// Occupancy of a channel or a workspace — the two-clocks refinement of
/// [`queue_depth`]. Splits the held threads by the working clock: `claimed`
/// (live lease, `work_started_at` unset) vs `working` (started). `queued` and
/// `blocked` cover the available (unassigned or lease-expired) threads exactly
/// as `queue_depth` does. The four sub-counts partition `open`.
pub async fn occupancy(
    pool: &PgPool,
    grace: &ClaimGrace,
    scope: QueueScope,
    readable_by: MemberId,
) -> Result<ChannelOccupancy, StoreError> {
    let row = sqlx::query(&queue_counts::occupancy_select(scope, &QUEUE_SQL))
        .bind(scope.id())
        .bind(readable_by.0)
        .bind(DM_CHANNEL_NAME)
        .bind(None::<&str>)
        .bind(None::<&str>)
        .bind(grace.lease_clock(chrono::Utc::now()))
        .bind(None::<&str>)
        .fetch_one(pool)
        .await?;
    Ok(ChannelOccupancy {
        open: row.get::<i64, _>("open_count"),
        queued: row.get::<i64, _>("queued_count"),
        claimed: row.get::<i64, _>("claimed_count"),
        working: row.get::<i64, _>("working_count"),
        blocked: row.get::<i64, _>("blocked_count"),
    })
}

/// Atomic claim-next in `scope` + its `ThreadAssignmentChanged` event in one
/// tx. Conditional: the event is appended **only** when a thread was claimed;
/// nothing to claim yields `(None, [])`. `previous_assignee_id` is `None`
/// (behaviour-preserving — matches the old route).
#[allow(clippy::too_many_arguments)]
pub(crate) async fn claim_next_with_event(
    pool: &PgPool,
    grace: &ClaimGrace,
    scope: ClaimScope,
    member_id: MemberId,
    lease_secs: Option<i64>,
    repo: Option<&str>,
    engine: Option<maidan_types::TaskEngine>,
    lane: Option<maidan_types::TaskLane>,
    kind: Option<maidan_types::TaskKind>,
) -> Result<(Option<Thread>, Vec<StoredEvent>), StoreError> {
    let mut tx = pool.begin().await?;
    let Some((thread, lapsed)) = claim_next_in_tx(
        &mut tx, grace, scope, member_id, lease_secs, repo, engine, lane, kind,
    )
    .await?
    else {
        tx.commit().await?;
        return Ok((None, Vec::new()));
    };
    let mut events = Vec::new();
    // A reclaim of an expired lease: the previous holder's claim ended.
    if let Some((holder, deadline, started)) = lapsed {
        events.push(end_lapsed_claim_in_tx(&mut tx, &thread, holder, deadline, started).await?);
    }
    events.push(append_assignment_event(&mut tx, &thread, member_id, None, None).await?);
    tx.commit().await?;
    Ok((Some(thread), events))
}

/// Reap up to `limit` lapsed leases on live threads that are not closed or
/// archived (a claim held into review lapses too), charging each
/// claim's worked time to its thread's wall budget and appending a
/// `ClaimExpired` (or, over budget, a `ClaimFailed`) for each dead holder, all
/// in one transaction. `SKIP LOCKED` lets concurrent reapers (one per replica)
/// and `claim_next` run beside it without waiting on, double-reporting or
/// double-charging the same thread.
pub async fn reap_expired_claims(
    pool: &PgPool,
    grace: &ClaimGrace,
    now: DateTime<Utc>,
    limit: i64,
) -> Result<Vec<StoredEvent>, StoreError> {
    // A holder that missed its heartbeats while the server was down keeps
    // its claim through the boot grace.
    if grace.holding(now) {
        return Ok(Vec::new());
    }
    let mut tx = pool.begin().await?;
    let rows = sqlx::query(
        "WITH lapsed AS (
             SELECT id, assignee_id AS prev_assignee, assignment_expires_at AS prev_deadline,
                    work_started_at AS prev_started
             FROM maidan_threads
             WHERE assignee_id IS NOT NULL
               AND assignment_expires_at IS NOT NULL AND assignment_expires_at < $1
               AND tombstoned_at IS NULL AND state NOT IN ('closed', 'archived')
             ORDER BY assignment_expires_at ASC, id ASC
             LIMIT $2
             FOR UPDATE SKIP LOCKED
         )
         UPDATE maidan_threads t SET assignee_id = NULL, assignment_expires_at = NULL, claim_lease_id = NULL, claimed_at = NULL, work_started_at = NULL, updated_at = $1
         FROM lapsed WHERE t.id = lapsed.id
         RETURNING t.id, t.channel_id, t.parent_thread_id, t.title, t.description, t.state, t.created_at, t.updated_at, t.tombstoned_at, t.assignee_id, t.assignment_expires_at, t.claim_lease_id, t.work_started_at, t.owner_id, t.created_by, lapsed.prev_assignee, lapsed.prev_deadline, lapsed.prev_started",
    )
    .bind(now)
    .bind(limit)
    .fetch_all(&mut *tx)
    .await?;
    let mut reaped = Vec::with_capacity(rows.len());
    for row in &rows {
        let (holder, deadline, started) = lapsed_claim(row).ok_or_else(|| {
            StoreError::InvalidInput("a reaped claim has no holder or deadline".into())
        })?;
        reaped.push((deadline, row_to_thread(row)?, holder, started));
    }
    reaped.sort_by_key(|(deadline, thread, _, _)| (*deadline, thread.id.0));
    let mut events = Vec::with_capacity(reaped.len());
    for (deadline, thread, holder, started) in &reaped {
        events.push(end_lapsed_claim_in_tx(&mut tx, thread, *holder, *deadline, *started).await?);
    }
    tx.commit().await?;
    Ok(events)
}

/// Return threads whose holder has waited on a person since before
/// `declared_before`. See [`crate::Store::return_human_timeouts`].
pub async fn return_human_timeouts(
    pool: &PgPool,
    now: DateTime<Utc>,
    declared_before: DateTime<Utc>,
    policy: &str,
    limit: i64,
) -> Result<Vec<StoredEvent>, StoreError> {
    let mut tx = pool.begin().await?;
    // Both rows locked: a person answering clears the declaration, and an
    // answer that lands first must win over the timeout.
    let candidates = sqlx::query(
        "SELECT t.id, t.assignee_id, t.claim_lease_id, s.note
         FROM maidan_threads t
         JOIN maidan_thread_status s ON s.thread_id = t.id AND s.declared_by = t.assignee_id
         WHERE s.status IN ($1, $2) AND s.declared_at < $3
           AND t.claim_lease_id IS NOT NULL AND t.work_started_at IS NOT NULL
           AND t.assignment_expires_at IS NOT NULL AND t.assignment_expires_at >= $4
           AND t.tombstoned_at IS NULL AND t.state = 'open'
         ORDER BY s.declared_at ASC, t.id ASC
         LIMIT $5
         FOR UPDATE OF t, s SKIP LOCKED",
    )
    .bind(DeclaredStatus::NeedsInput.as_str())
    .bind(DeclaredStatus::NeedsReview.as_str())
    .bind(declared_before)
    .bind(now)
    .bind(limit)
    .fetch_all(&mut *tx)
    .await?;
    let mut events = Vec::with_capacity(candidates.len());
    for candidate in &candidates {
        let thread_id = ThreadId(candidate.get("id"));
        let holder = MemberId(candidate.get("assignee_id"));
        let lease = ClaimLeaseId(candidate.get("claim_lease_id"));
        let note: String = candidate.get("note");
        release_fenced_in_tx(&mut tx, thread_id, holder, lease, now).await?;
        sqlx::query("DELETE FROM maidan_thread_status WHERE thread_id = $1")
            .bind(thread_id.0)
            .execute(&mut *tx)
            .await?;
        let (workspace_id, channel_id) = events::thread_scope_in_tx(&mut tx, thread_id).await?;
        let event = Event::WaitTimedOut {
            occurred_at: Utc::now(),
            workspace_id,
            channel_id,
            thread_id,
            policy: policy.to_string(),
            reason: (!note.trim().is_empty()).then_some(note),
        };
        events.push(events::append_in_tx(&mut tx, &event).await?);
    }
    tx.commit().await?;
    Ok(events)
}

/// Report leased claims taken before `claimed_before` that their holder never
/// acknowledged, once per claim. See [`Store::report_unacknowledged_claims`].
pub async fn report_unacknowledged_claims(
    pool: &PgPool,
    now: DateTime<Utc>,
    claimed_before: DateTime<Utc>,
    limit: i64,
) -> Result<Vec<StoredEvent>, StoreError> {
    let mut tx = pool.begin().await?;
    let rows = sqlx::query(
        "WITH stale AS (
             SELECT id FROM maidan_threads
             WHERE claim_lease_id IS NOT NULL AND work_started_at IS NULL
               AND assignee_id IS NOT NULL
               AND claimed_at IS NOT NULL AND claimed_at < $1
               AND assignment_expires_at IS NOT NULL AND assignment_expires_at >= $2
               AND unacknowledged_lease_id IS DISTINCT FROM claim_lease_id
               AND tombstoned_at IS NULL AND state = 'open'
             ORDER BY claimed_at ASC, id ASC
             LIMIT $3
             FOR UPDATE SKIP LOCKED
         )
         UPDATE maidan_threads t SET unacknowledged_lease_id = t.claim_lease_id
         FROM stale WHERE t.id = stale.id
         RETURNING t.id, t.channel_id, t.parent_thread_id, t.title, t.description, t.state, t.created_at, t.updated_at, t.tombstoned_at, t.assignee_id, t.assignment_expires_at, t.claim_lease_id, t.work_started_at, t.owner_id, t.created_by, t.claimed_at",
    )
    .bind(claimed_before)
    .bind(now)
    .bind(limit)
    .fetch_all(&mut *tx)
    .await?;
    let mut stale = rows
        .iter()
        .map(|row| {
            Ok((
                row.get::<DateTime<Utc>, _>("claimed_at"),
                row_to_thread(row)?,
            ))
        })
        .collect::<Result<Vec<_>, StoreError>>()?;
    stale.sort_by_key(|(claimed_at, thread)| (*claimed_at, thread.id.0));
    let mut events = Vec::with_capacity(stale.len());
    for (claimed_at, thread) in &stale {
        events.push(append_claim_unacknowledged_event(&mut tx, thread, *claimed_at).await?);
    }
    tx.commit().await?;
    Ok(events)
}

async fn append_claim_unacknowledged_event(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    thread: &Thread,
    claimed_at: DateTime<Utc>,
) -> Result<StoredEvent, StoreError> {
    let member_id = thread
        .assignee_id
        .ok_or_else(|| StoreError::InvalidInput("an unacknowledged claim has no holder".into()))?;
    let (workspace_id, channel_id) = events::thread_scope_in_tx(tx, thread.id).await?;
    let event = Event::ClaimUnacknowledged {
        occurred_at: Utc::now(),
        workspace_id,
        channel_id,
        thread_id: thread.id,
        member_id,
        claimed_at,
        thread: thread.clone(),
    };
    events::append_in_tx(tx, &event).await
}

/// Report live claims due a `ClaimStalled` for `reason`, once per claim per
/// reason. See [`Store::report_stalled_claims`]. The no-progress clock is
/// judged in Rust ([`crate::stall::StallCandidate`]) so both backends share
/// it; each report is a guarded update on the same fencing token, so a claim
/// released, renewed onto a new token or reported since the read is skipped.
pub async fn report_stalled_claims(
    pool: &PgPool,
    now: DateTime<Utc>,
    reason: ClaimStallReason,
    cutoff: DateTime<Utc>,
    limit: i64,
) -> Result<Vec<StoredEvent>, StoreError> {
    let (column, filter) = crate::stall::stall_scan(reason);
    let mut tx = pool.begin().await?;
    let candidates = sqlx::query(&format!(
        "SELECT t.id, t.claim_lease_id, t.work_started_at,{progress},{status}
         FROM maidan_threads t
         WHERE t.claim_lease_id IS NOT NULL AND t.assignee_id IS NOT NULL
           AND t.assignment_expires_at IS NOT NULL AND t.assignment_expires_at >= $1
           AND t.{column} IS DISTINCT FROM t.claim_lease_id
           AND t.tombstoned_at IS NULL AND t.state = 'open'
           AND {filter}$2
         ORDER BY t.assignment_expires_at ASC, t.id ASC",
        progress = crate::stall::PROGRESS_COLUMNS,
        status = crate::stall::HOLDER_STATUS_COLUMN,
    ))
    .bind(now)
    .bind(cutoff)
    .fetch_all(&mut *tx)
    .await?;
    let mut events = Vec::new();
    for candidate in &candidates {
        if events.len() as i64 >= limit {
            break;
        }
        let seen = crate::stall::StallCandidate {
            work_started_at: candidate.get("work_started_at"),
            holder_posted_at: candidate.get("holder_posted_at"),
            holder_declared_at: candidate.get("holder_declared_at"),
            holder_checkpoint_at: candidate.get("holder_checkpoint_at"),
            holder_status: candidate.get("holder_status"),
        };
        if !seen.is_due(reason, cutoff) {
            continue;
        }
        let id: Uuid = candidate.get("id");
        let lease: Uuid = candidate.get("claim_lease_id");
        let Some(row) = sqlx::query(&format!(
            "UPDATE maidan_threads SET {column} = claim_lease_id
             WHERE id = $1 AND claim_lease_id = $2 AND {column} IS DISTINCT FROM claim_lease_id
             RETURNING id, channel_id, parent_thread_id, title, description, state, created_at, updated_at, tombstoned_at, assignee_id, assignment_expires_at, claim_lease_id, work_started_at, owner_id, created_by"
        ))
        .bind(id)
        .bind(lease)
        .fetch_optional(&mut *tx)
        .await?
        else {
            continue;
        };
        let thread = row_to_thread(&row)?;
        let member_id = thread
            .assignee_id
            .ok_or_else(|| StoreError::InvalidInput("a stalled claim has no holder".into()))?;
        let lease_expires_at = thread
            .assignment_expires_at
            .ok_or_else(|| StoreError::InvalidInput("a stalled claim has no lease".into()))?;
        let (workspace_id, channel_id) = events::thread_scope_in_tx(&mut tx, thread.id).await?;
        let event = Event::ClaimStalled {
            occurred_at: Utc::now(),
            workspace_id,
            channel_id,
            thread_id: thread.id,
            member_id,
            reason,
            last_progress_at: seen.last_progress_at(),
            lease_expires_at,
            thread,
        };
        events.push(events::append_in_tx(&mut tx, &event).await?);
    }
    tx.commit().await?;
    Ok(events)
}

/// Extend a claim's lease (heartbeat), only for the current assignee whose
/// lease is still live. A lease that expired is lost even before the reaper
/// frees it: `claim_next` may already have handed the thread on, so renewing
/// it would let two members believe they hold it. `NotFound` if the thread
/// does not exist; `ClaimLost` if the caller does not hold it under a live
/// `lease_id`.
pub async fn renew_claim(
    pool: &PgPool,
    grace: &ClaimGrace,
    thread_id: ThreadId,
    member_id: MemberId,
    lease_id: ClaimLeaseId,
    lease_secs: i64,
) -> Result<Thread, StoreError> {
    let now = chrono::Utc::now();
    let expires = now + chrono::Duration::seconds(lease_secs);
    // The deadline is compared with the clock `claim_next` reads to call it
    // lapsed (the app clock, through the boot grace), so the two never both
    // see the same lease as theirs.
    let row = sqlx::query(
        "UPDATE maidan_threads SET assignment_expires_at = $1, updated_at = $5
         WHERE id = $2 AND assignee_id = $3 AND claim_lease_id = $4 AND tombstoned_at IS NULL
           AND (assignment_expires_at IS NULL OR assignment_expires_at >= $6)
         RETURNING id, channel_id, parent_thread_id, title, description, state, created_at, updated_at, tombstoned_at, assignee_id, assignment_expires_at, claim_lease_id, work_started_at, owner_id, created_by",
    )
    .bind(expires)
    .bind(thread_id.0)
    .bind(member_id.0)
    .bind(lease_id.0)
    .bind(now)
    .bind(grace.lease_clock(now))
    .fetch_optional(pool)
    .await?;
    match row {
        Some(row) => row_to_thread(&row),
        None => Err(fence_refusal(pool, thread_id, lease_id).await?),
    }
}

/// Why a claim-fenced write found no row: the thread does not exist, or the
/// caller's lease is not its live claim.
pub(super) async fn fence_refusal(
    pool: &PgPool,
    thread_id: ThreadId,
    lease_id: ClaimLeaseId,
) -> Result<StoreError, StoreError> {
    let exists: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM maidan_threads WHERE id = $1)")
            .bind(thread_id.0)
            .fetch_one(pool)
            .await?;
    Ok(if exists {
        crate::thread_results::claim_lost(lease_id)
    } else {
        StoreError::NotFound
    })
}

/// Stamp the working clock: the current holder acknowledges the claim and
/// begins work. Fenced by `(assignee_id, claim_lease_id)` under a live lease,
/// as `renew_claim` is — only the live holder presenting the matching token
/// can start the clock, and a lease that lapsed is lost even before the
/// reaper frees it. `COALESCE` keeps the first start time, so a
/// re-acknowledge within the same claim epoch is idempotent (a reclaim reset
/// `work_started_at` to NULL, so the next holder stamps fresh). `NotFound` if
/// the thread does not exist; `ClaimLost` if the caller does not hold it
/// under a live `lease_id`.
pub async fn acknowledge_claim(
    pool: &PgPool,
    grace: &ClaimGrace,
    thread_id: ThreadId,
    member_id: MemberId,
    lease_id: ClaimLeaseId,
) -> Result<Thread, StoreError> {
    // The deadline is compared with the clock `renew_claim` and `claim_next`
    // read (the app clock, through the boot grace).
    let row = sqlx::query(
        "UPDATE maidan_threads SET work_started_at = COALESCE(work_started_at, $4), updated_at = $4
         WHERE id = $1 AND assignee_id = $2 AND claim_lease_id = $3 AND tombstoned_at IS NULL
           AND (assignment_expires_at IS NULL OR assignment_expires_at >= $5)
         RETURNING id, channel_id, parent_thread_id, title, description, state, created_at, updated_at, tombstoned_at, assignee_id, assignment_expires_at, claim_lease_id, work_started_at, owner_id, created_by",
    )
    .bind(thread_id.0)
    .bind(member_id.0)
    .bind(lease_id.0)
    .bind(crate::clock::db_now())
    .bind(grace.lease_clock(chrono::Utc::now()))
    .fetch_optional(pool)
    .await?;
    match row {
        Some(row) => row_to_thread(&row),
        None => Err(fence_refusal(pool, thread_id, lease_id).await?),
    }
}

/// A plain release (no decline) of the claim under `lease_id`:
/// [`release_fenced_in_tx`], then the member's backoff from the thread, set
/// when the hold was empty and cleared when it was not
/// ([`thread_workers::record_release_in_tx`]). The hold's start is read
/// first, under the row lock, since the release clears it.
async fn release_plain_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    thread_id: ThreadId,
    member_id: MemberId,
    lease_id: ClaimLeaseId,
    lease_clock: DateTime<Utc>,
) -> Result<Thread, StoreError> {
    let claimed_at = sqlx::query(
        "SELECT claimed_at FROM maidan_threads
         WHERE id = $1 AND assignee_id = $2 AND claim_lease_id = $3
         FOR UPDATE",
    )
    .bind(thread_id.0)
    .bind(member_id.0)
    .bind(lease_id.0)
    .fetch_optional(&mut **tx)
    .await?
    .and_then(|row| row.get::<Option<DateTime<Utc>>, _>("claimed_at"));
    let thread = release_fenced_in_tx(tx, thread_id, member_id, lease_id, lease_clock).await?;
    // Every claim stamps `claimed_at` with its token; a hold without one has
    // no start to judge its progress from, so its backoff is left alone.
    if let Some(claimed_at) = claimed_at {
        thread_workers::record_release_in_tx(
            tx,
            thread_id,
            member_id,
            lease_id,
            claimed_at,
            crate::clock::db_now(),
        )
        .await?;
    }
    Ok(thread)
}

/// Release a claim (graceful handoff): the current holder returns the thread to
/// the queue immediately instead of waiting for the lease to lapse — e.g. an
/// agent shutting down on SIGTERM. Fenced by `(assignee_id, claim_lease_id)`
/// under a live lease; clears the assignee, lease, and working clock in one
/// write. `NotFound` if the thread does not exist; `ClaimLost` if the caller
/// does not hold it under a live `lease_id`, as `renew_claim` answers. An
/// empty hold backs the member off the thread ([`release_plain_in_tx`]).
pub async fn release_claim(
    pool: &PgPool,
    grace: &ClaimGrace,
    thread_id: ThreadId,
    member_id: MemberId,
    lease_id: ClaimLeaseId,
) -> Result<Thread, StoreError> {
    let mut tx = pool.begin().await?;
    let clock = grace.lease_clock(chrono::Utc::now());
    match release_plain_in_tx(&mut tx, thread_id, member_id, lease_id, clock).await {
        Ok(thread) => {
            tx.commit().await?;
            Ok(thread)
        }
        Err(StoreError::NotFound) => {
            tx.rollback().await?;
            Err(fence_refusal(pool, thread_id, lease_id).await?)
        }
        Err(err) => Err(err),
    }
}

/// The body of [`release_claim_with_event`], in the caller's transaction:
/// `NotFound` when the fence finds no live claim under `lease_id`.
async fn release_with_event_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    thread_id: ThreadId,
    member_id: MemberId,
    lease_id: ClaimLeaseId,
    lease_clock: DateTime<Utc>,
    decline: Option<ClaimDecline>,
) -> Result<(Thread, StoredEvent), StoreError> {
    if matches!(decline, Some(ClaimDecline::NoCapacity { .. })) {
        super::members::lock_capacity_hold_in_tx(tx, member_id, false).await?;
    }
    if let Some(decline) = decline {
        super::review_family::refuse_unfounded_decline_in_tx(
            tx,
            thread_id,
            member_id,
            lease_id,
            decline,
            lease_clock,
        )
        .await?;
    }
    // A decline says why the claimant let go, so it leaves the empty-release
    // backoff as it was: only a plain release is judged by its progress.
    let thread = match decline {
        Some(_) => release_fenced_in_tx(tx, thread_id, member_id, lease_id, lease_clock).await?,
        None => release_plain_in_tx(tx, thread_id, member_id, lease_id, lease_clock).await?,
    };
    // In the release's transaction and after its fence, so only the holder
    // of the live lease records a decline, and only with its release. A
    // member out of capacity said nothing about this thread, so it is kept on
    // the member, and the thread is its to take again once it is back.
    match decline {
        Some(ClaimDecline::NoCapacity { until }) => {
            super::members::hold_for_capacity_in_tx(tx, member_id, until).await?;
        }
        Some(decline) => {
            super::review_family::record_decline_in_tx(tx, thread_id, member_id, decline).await?;
            // A review its author's own family may not do says nothing about
            // the task; one nobody could work does.
            if decline == ClaimDecline::Unworkable {
                super::failed_claims::count_in_tx(tx, thread_id).await?;
            }
        }
        None => {}
    }
    let note = decline.map(ClaimDecline::note);
    let stored = append_assignment_event(tx, &thread, member_id, Some(member_id), note).await?;
    Ok((thread, stored))
}

/// Release a claim and append its `ThreadAssignmentChanged` event in one tx.
/// The previous assignee is the caller (the fence guarantees it). `NotFound`
/// if the thread does not exist; `ClaimLost` if the caller does not hold it
/// under a live `lease_id`.
pub async fn release_claim_with_event(
    pool: &PgPool,
    grace: &ClaimGrace,
    thread_id: ThreadId,
    member_id: MemberId,
    lease_id: ClaimLeaseId,
    decline: Option<ClaimDecline>,
) -> Result<(Thread, StoredEvent), StoreError> {
    let mut tx = pool.begin().await?;
    let clock = grace.lease_clock(chrono::Utc::now());
    let released =
        release_with_event_in_tx(&mut tx, thread_id, member_id, lease_id, clock, decline).await;
    match released {
        Ok(released) => {
            tx.commit().await?;
            Ok(released)
        }
        // The fence found no live claim under `lease_id`: told apart from a
        // thread that does not exist after the rollback, as `renew_claim` is.
        Err(StoreError::NotFound) => {
            tx.rollback().await?;
            Err(fence_refusal(pool, thread_id, lease_id).await?)
        }
        Err(err) => Err(err),
    }
}

/// Release every live leased claim `member_id` holds in `workspace_id`, each
/// as `release_claim_with_event` releases one, in one transaction. See
/// [`crate::store::ThreadStore::release_member_claims_with_events`].
pub async fn release_member_claims_with_events(
    pool: &PgPool,
    grace: &ClaimGrace,
    workspace_id: WorkspaceId,
    member_id: MemberId,
    note: Option<String>,
) -> Result<Vec<(Thread, StoredEvent)>, StoreError> {
    let mut tx = pool.begin().await?;
    // Locked in id order so two callers cannot deadlock on each other's rows,
    // and a concurrent renew or result write waits for this release instead
    // of racing it. A row that changed hands while we waited no longer matches
    // and is left out. A thread the member can no longer read is left too, as
    // `release_claim` refuses it: its lease lapses as before.
    let readable = crate::thread_access::readable_thread("t.id", "$1", "$2", "$4");
    let clock = grace.lease_clock(chrono::Utc::now());
    let held = sqlx::query(&format!(
        "SELECT t.id, t.claim_lease_id FROM maidan_threads t
         JOIN maidan_channels c ON c.id = t.channel_id
         WHERE c.workspace_id = $1 AND t.assignee_id = $2
           AND t.claim_lease_id IS NOT NULL
           AND t.assignment_expires_at IS NOT NULL AND t.assignment_expires_at >= $3
           AND t.tombstoned_at IS NULL AND t.state NOT IN ('closed', 'archived')
           AND {readable}
         ORDER BY t.id
         FOR UPDATE OF t",
    ))
    .bind(workspace_id.0)
    .bind(member_id.0)
    .bind(clock)
    .bind(DM_CHANNEL_NAME)
    .fetch_all(&mut *tx)
    .await?;
    let mut released = Vec::with_capacity(held.len());
    for row in &held {
        let thread_id = ThreadId(row.get("id"));
        let lease = ClaimLeaseId(row.get("claim_lease_id"));
        let thread = match release_fenced_in_tx(&mut tx, thread_id, member_id, lease, clock).await {
            Ok(thread) => thread,
            // The fence on the lease we read: a claim that moved on is not ours.
            Err(StoreError::NotFound) => continue,
            Err(err) => return Err(err),
        };
        let stored =
            append_assignment_event(&mut tx, &thread, member_id, Some(member_id), note.clone())
                .await?;
        released.push((thread, stored));
    }
    tx.commit().await?;
    Ok(released)
}

pub async fn list_for_workspace(
    pool: &PgPool,
    workspace_id: WorkspaceId,
) -> Result<Vec<Thread>, StoreError> {
    let rows = sqlx::query(
        "SELECT t.id, t.channel_id, t.parent_thread_id, t.title, t.description, t.state,
                t.created_at, t.updated_at, t.tombstoned_at, t.assignee_id, t.assignment_expires_at, t.claim_lease_id, t.work_started_at, t.owner_id, t.created_by
         FROM maidan_threads t
         JOIN maidan_channels c ON c.id = t.channel_id
         WHERE c.workspace_id = $1
         ORDER BY t.created_at DESC",
    )
    .bind(workspace_id.0)
    .fetch_all(pool)
    .await?;
    rows.iter().map(row_to_thread).collect()
}

/// One keyset page of a workspace's live threads, ordered `(created_at, id)`
/// ascending. `after` is an exclusive cursor (the last thread id of the prior
/// page); `None` starts from the beginning. Filters tombstoned threads in SQL
/// and `LIMIT`s in the DB, so context assembly no longer loads every thread.
pub async fn page_for_workspace(
    pool: &PgPool,
    workspace_id: WorkspaceId,
    after: Option<ThreadId>,
    limit: i64,
    reader_id: MemberId,
) -> Result<Vec<Thread>, StoreError> {
    // Read access is filtered in the query, so a thread the reader cannot
    // read never crowds out the page limit. `readable_row` has no
    // reader-less form: the reader is required.
    let readable = readable_row("t.id", "$1", "$4::uuid", "$5");
    let sql = format!(
        "SELECT t.id, t.channel_id, t.parent_thread_id, t.title, t.description, t.state,
                t.created_at, t.updated_at, t.tombstoned_at, t.assignee_id, t.assignment_expires_at, t.claim_lease_id, t.work_started_at, t.owner_id, t.created_by
         FROM maidan_threads t
         JOIN maidan_channels c ON c.id = t.channel_id
         WHERE c.workspace_id = $1
           AND t.tombstoned_at IS NULL
           AND ($2::uuid IS NULL OR (t.created_at, t.id) > (
                 SELECT ct.created_at, ct.id FROM maidan_threads ct WHERE ct.id = $2
               ))
           AND ({readable})
         ORDER BY t.created_at ASC, t.id ASC
         LIMIT $3",
    );
    let rows = sqlx::query(&sql)
        .bind(workspace_id.0)
        .bind(after.map(|t| t.0))
        .bind(limit.max(0))
        .bind(reader_id.0)
        .bind(DM_CHANNEL_NAME)
        .fetch_all(pool)
        .await?;
    rows.iter().map(row_to_thread).collect()
}

/// One keyset page of a workspace's live threads matching a
/// [`WorkspaceThreadSearch`]'s attribute filter, in the search's direction.
/// The filter applies before the limit, so a page is a full page of
/// matches. The attributes join is a LEFT JOIN because a thread with no
/// attributes row still matches the fields it reads with by default
/// (`kind`, `threat_model`); the optional fields match only a stored
/// value, which the plain equality gives for free, since a NULL column
/// never equals. Returned threads carry their attributes.
pub async fn find_for_workspace(
    pool: &PgPool,
    workspace_id: WorkspaceId,
    search: crate::store::WorkspaceThreadSearch,
) -> Result<Vec<Thread>, StoreError> {
    // A cursor must be a live thread the caller can read, in this workspace.
    // A foreign, unreadable, tombstoned or made-up id all get the same refusal,
    // so the cursor cannot tell one of those from another. The relation in
    // `ref.<relation>` is checked for syntax only: an unused one is an empty page.
    if let Some(after) = search.after {
        let readable = readable_row("t.id", "$1", "$3::uuid", "$4");
        let sql = format!(
            "SELECT 1 FROM maidan_threads t JOIN maidan_channels c ON c.id = t.channel_id
             WHERE t.id = $2 AND c.workspace_id = $1 AND t.tombstoned_at IS NULL
               AND ({readable})",
        );
        let known = sqlx::query(&sql)
            .bind(workspace_id.0)
            .bind(after.0)
            .bind(search.reader_id.0)
            .bind(DM_CHANNEL_NAME)
            .fetch_optional(pool)
            .await?;
        if known.is_none() {
            return Err(StoreError::InvalidInput(
                "cursor is not a thread you can read in this workspace: pass the last thread id of the prior page".into(),
            ));
        }
    }
    let cursor = search.after.map(|t| t.0);
    let (direction, beyond) = if search.newest_first {
        ("DESC", "<")
    } else {
        ("ASC", ">")
    };
    // Numbered placeholders throughout, as in `page_for_workspace`: the
    // readable fragment's member placeholder and each filter value appear
    // more than once in the SQL but bind once.
    let readable = readable_row("t.id", "$1", "$3::uuid", "$4");
    let sql = format!(
        "SELECT t.id, t.channel_id, t.parent_thread_id, t.title, t.description, t.state,
                t.created_at, t.updated_at, t.tombstoned_at, t.assignee_id, t.assignment_expires_at, t.claim_lease_id, t.work_started_at, t.owner_id, t.created_by,
                a.thread_id AS attr_thread_id, a.kind AS kind, a.engine AS engine,
                a.threat_model AS threat_model, a.size AS size, a.acceptance AS acceptance,
                a.linear_issue AS linear_issue, a.tier AS tier, a.lane AS lane,
                a.review_family AS review_family, a.author_family AS author_family, a.repo AS repo,
                a.preferred_claimant AS preferred_claimant, a.prefer_until AS prefer_until
         FROM maidan_threads t
         JOIN maidan_channels c ON c.id = t.channel_id
         LEFT JOIN maidan_thread_attributes a ON a.thread_id = t.id
         WHERE c.workspace_id = $1
           AND t.tombstoned_at IS NULL
           AND ($2::uuid IS NULL OR (t.created_at, t.id) {beyond} (
                 SELECT ct.created_at, ct.id FROM maidan_threads ct WHERE ct.id = $2
               ))
           AND ({readable})
           AND ($5::text IS NULL OR COALESCE(a.kind, 'change') = $5)
           AND ($6::text IS NULL OR a.engine = $6)
           AND ($7::boolean IS NULL OR COALESCE(a.threat_model, false) = $7)
           AND ($8::text IS NULL OR a.size = $8)
           AND ($9::text IS NULL OR a.linear_issue = $9)
           AND ($10::text IS NULL OR a.tier = $10)
           AND ($11::text IS NULL OR a.lane = $11)
           AND ($12::text IS NULL OR a.review_family = $12)
           AND ($16::text IS NULL OR a.repo = $16)
           AND ($13::uuid IS NULL OR EXISTS (
                 SELECT 1 FROM maidan_references r
                 WHERE r.src_kind = 'thread' AND r.src_id = t.id
                   AND r.dst_kind = 'thread' AND r.dst_id = $13
                   AND r.relation = $15
               ))
         ORDER BY t.created_at {direction}, t.id {direction}
         LIMIT $14",
    );
    let filter = &search.filter;
    let rows = sqlx::query(&sql)
        .bind(workspace_id.0)
        .bind(cursor)
        .bind(search.reader_id.0)
        .bind(DM_CHANNEL_NAME)
        .bind(filter.kind.map(|kind| kind.as_str()))
        .bind(filter.engine.map(|engine| engine.as_str()))
        .bind(filter.threat_model)
        .bind(filter.size.map(|size| size.as_str()))
        .bind(filter.linear_issue.as_deref())
        .bind(filter.tier.map(|tier| tier.as_str()))
        .bind(filter.lane.map(|lane| lane.as_str()))
        .bind(filter.review_family.as_deref())
        .bind(filter.reference.as_ref().map(|(_, dst)| dst.0))
        .bind(search.limit.max(0))
        .bind(
            filter
                .reference
                .as_ref()
                .map(|(relation, _)| relation.as_str()),
        )
        .bind(filter.repo.as_deref())
        .fetch_all(pool)
        .await?;
    rows.iter()
        .map(|row| {
            let mut thread = row_to_thread(row)?;
            thread.attributes = Some(super::thread_attributes::search_row_attributes(row)?);
            Ok(thread)
        })
        .collect()
}

/// One keyset page of a channel's **live** threads, selected by
/// [`ThreadPageQuery`]: `(created_at, id)` in the query's direction, the
/// cursor exclusive in that direction, and the `since`, `result_kind` and
/// `status` filters applied before the limit. The channel-scoped twin of
/// [`page_for_workspace`] — bounds the previously-unbounded channel thread
/// list.
pub async fn page_for_channel(
    pool: &PgPool,
    channel_id: ChannelId,
    query: ThreadPageQuery,
) -> Result<Vec<Thread>, StoreError> {
    let (direction, beyond) = if query.newest_first {
        ("DESC", "<")
    } else {
        ("ASC", ">")
    };
    let sql = format!(
        "SELECT t.id, t.channel_id, t.parent_thread_id, t.title, t.description, t.state,
                t.created_at, t.updated_at, t.tombstoned_at, t.assignee_id, t.assignment_expires_at, t.claim_lease_id, t.work_started_at, t.owner_id, t.created_by,
                (t.state IN ('closed', 'archived') AND NOT EXISTS (
                   SELECT 1 FROM maidan_thread_reviews r
                   WHERE r.thread_id = t.id AND r.decision = 'approve' AND r.dismissed_at IS NULL
                 )) AS closed_without_review,{progress}
         FROM maidan_threads t
         WHERE t.channel_id = $1
           AND t.tombstoned_at IS NULL
           AND ($2::uuid IS NULL OR (t.created_at, t.id) {beyond} (
                 SELECT ct.created_at, ct.id FROM maidan_threads ct WHERE ct.id = $2
               ))
           AND ($3::timestamptz IS NULL OR t.created_at >= $3)
           AND ($4::text IS NULL OR EXISTS (
                 SELECT 1 FROM maidan_thread_results r
                 WHERE r.thread_id = t.id AND r.result_kind = $4
               ))
           AND ($5::text IS NULL OR EXISTS (
                 SELECT 1 FROM maidan_thread_status s
                 WHERE s.thread_id = t.id AND s.status = $5
               ))
         ORDER BY t.created_at {direction}, t.id {direction}
         LIMIT $6",
        progress = crate::stall::PROGRESS_COLUMNS,
    );
    let rows = sqlx::query(&sql)
        .bind(channel_id.0)
        .bind(query.after.map(|t| t.0))
        .bind(query.since)
        .bind(query.result_kind)
        .bind(query.status.map(|s| s.as_str()))
        .bind(query.limit.max(0))
        .fetch_all(pool)
        .await?;
    rows.iter().map(row_to_board_thread).collect()
}

/// The parent check that decides, inside the insert's transaction. The
/// [`validate_parent`] precheck runs on the pool, so a parent archived or
/// removed after it would otherwise still take the child. `FOR SHARE` (not
/// `FOR KEY SHARE`, which an archive's update does not wait on) holds the
/// parent until this transaction ends: an archive that committed first is seen
/// here, and one that starts later waits for the child to land.
async fn validate_parent_on(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    channel_id: ChannelId,
    parent_thread_id: Option<ThreadId>,
) -> Result<(), StoreError> {
    let Some(parent_id) = parent_thread_id else {
        return Ok(());
    };
    let row = sqlx::query(
        "SELECT channel_id, state, tombstoned_at IS NOT NULL AS gone
         FROM maidan_threads WHERE id = $1 FOR SHARE",
    )
    .bind(parent_id.0)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(StoreError::NotFound)?;
    if row.get::<Uuid, _>("channel_id") != channel_id.0 || row.get::<bool, _>("gone") {
        return Err(StoreError::NotFound);
    }
    if row.get::<String, _>("state") == ThreadState::Archived.as_str() {
        return Err(StoreError::Conflict(
            "cannot create child under an archived parent".into(),
        ));
    }
    Ok(())
}

async fn validate_parent(
    pool: &PgPool,
    channel_id: ChannelId,
    parent_thread_id: Option<ThreadId>,
) -> Result<(), StoreError> {
    let Some(parent_id) = parent_thread_id else {
        return Ok(());
    };
    let parent = get(pool, parent_id).await?;
    // A parent in another channel reads as missing, like one that does not
    // exist, so the refusal does not tell a caller which ids are real.
    if parent.channel_id != channel_id || parent.tombstoned_at.is_some() {
        return Err(StoreError::NotFound);
    }
    if parent.state == ThreadState::Archived {
        return Err(StoreError::Conflict(
            "cannot create child under an archived parent".into(),
        ));
    }
    Ok(())
}

/// Enforce the workspace's spawn budget when creating a CHILD thread, inside
/// the insert's transaction: refuse once the parent already holds
/// `max_children` children, or once its nesting would exceed `max_depth`. Root
/// threads (no parent) and workspaces with no budget are unrestricted. A
/// refusal is a typed `SpawnRejected` → REST 409 / MCP InvalidParams, and it
/// carries the payload the route publishes as `ThreadSpawnDenied`.
/// Coordination cost is n(n-1)/2 — do not admit a further agent onto a late
/// claim.
///
/// The count decides in the same transaction as the insert. Before it, the
/// parent row is locked `FOR NO KEY UPDATE`, which conflicts with itself and
/// with the `FOR UPDATE` a plan takes on its parent, but not with the
/// `FOR KEY SHARE` a child's foreign key takes. Two creates under one parent
/// therefore count one after the other, and under READ COMMITTED the second
/// count sees the child the first committed, so only one takes the last slot.
/// A parent with no `max_children` cap is not locked.
async fn enforce_spawn_budget_on(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    channel_id: ChannelId,
    parent_thread_id: Option<ThreadId>,
) -> Result<(), StoreError> {
    let Some(parent_id) = parent_thread_id else {
        return Ok(());
    };
    let Some(workspace_id) =
        sqlx::query_scalar::<_, Uuid>("SELECT workspace_id FROM maidan_channels WHERE id = $1")
            .bind(channel_id.0)
            .fetch_optional(&mut **tx)
            .await?
    else {
        return Ok(());
    };
    let workspace_id = maidan_types::WorkspaceId(workspace_id);
    let Some(budget) = super::spawn::get_budget(&mut **tx, workspace_id).await? else {
        return Ok(());
    };
    let refuse = |axis, limit, observed| {
        Err(StoreError::spawn_rejected(SpawnDenial {
            workspace_id,
            channel_id,
            thread_id: parent_id,
            axis,
            limit,
            observed,
        }))
    };
    if let Some(max_children) = budget.max_children {
        sqlx::query("SELECT 1 FROM maidan_threads WHERE id = $1 FOR NO KEY UPDATE")
            .bind(parent_id.0)
            .execute(&mut **tx)
            .await?;
        let children = super::spawn::count_active_children(&mut **tx, parent_id).await?;
        if children >= max_children {
            return refuse(SpawnAxis::Children, max_children, children);
        }
    }
    if let Some(max_depth) = budget.max_depth {
        let depth = super::spawn::thread_depth(&mut **tx, parent_id).await?;
        if depth >= max_depth {
            return refuse(SpawnAxis::Depth, max_depth, depth);
        }
    }
    Ok(())
}

/// A thread read for a board: the row plus its `closed_without_review` and
/// progress columns, which only the board's reads select.
fn row_to_board_thread(row: &sqlx::postgres::PgRow) -> Result<Thread, StoreError> {
    let mut thread = row_to_thread(row)?;
    thread.closed_without_review = row.get("closed_without_review");
    crate::stall::set_last_progress(
        &mut thread,
        row.get("holder_posted_at"),
        row.get("holder_declared_at"),
        row.get("holder_checkpoint_at"),
    );
    Ok(thread)
}

pub(super) fn row_to_thread(row: &sqlx::postgres::PgRow) -> Result<Thread, StoreError> {
    let state_str: String = row.get("state");
    let state = parse_state(&state_str)?;
    let parent: Option<Uuid> = row.get("parent_thread_id");
    let assignee: Option<Uuid> = row.get("assignee_id");
    let owner: Option<Uuid> = row.get("owner_id");
    Ok(Thread {
        id: ThreadId(row.get::<Uuid, _>("id")),
        channel_id: ChannelId(row.get::<Uuid, _>("channel_id")),
        parent_thread_id: parent.map(ThreadId),
        title: row.get("title"),
        // `try_get`: not every SELECT that feeds this mapper lists the
        // column (the 0142 migration added it after most were written);
        // those rows read as undescribed rather than failing.
        description: row
            .try_get::<Option<String>, _>("description")
            .unwrap_or(None),
        state,
        assignee_id: assignee.map(MemberId),
        assignment_expires_at: row.get::<Option<DateTime<Utc>>, _>("assignment_expires_at"),
        claim_lease_id: row
            .get::<Option<Uuid>, _>("claim_lease_id")
            .map(ClaimLeaseId),
        work_started_at: row.get::<Option<DateTime<Utc>>, _>("work_started_at"),
        owner_id: owner.map(MemberId),
        created_at: row.get::<DateTime<Utc>, _>("created_at"),
        updated_at: row.get::<DateTime<Utc>, _>("updated_at"),
        tombstoned_at: row.get::<Option<DateTime<Utc>>, _>("tombstoned_at"),
        status: None,
        block: None,
        attributes: None,
        closed_without_review: false,
        last_progress_at: None,
        stalled: false,
        human_wait: None,
        checkpoint: None,
        question: None,
        notices: Vec::new(),
        plan_state: None,
        withheld: None,
        ci: Vec::new(),
        created_by: row.get::<Option<Uuid>, _>("created_by").map(MemberId),
    })
}

fn parse_state(state_str: &str) -> Result<ThreadState, StoreError> {
    match state_str {
        "open" => Ok(ThreadState::Open),
        "in_review" => Ok(ThreadState::InReview),
        "closed" => Ok(ThreadState::Closed),
        "archived" => Ok(ThreadState::Archived),
        other => Err(StoreError::InvalidInput(format!(
            "unknown thread state: {other}"
        ))),
    }
}

/// See [`crate::Store::count_stalled_threads`].
pub async fn count_stalled_threads(
    pool: &PgPool,
    now: DateTime<Utc>,
    progress_before: DateTime<Utc>,
) -> Result<i64, StoreError> {
    let row = sqlx::query(
        "SELECT COUNT(*) AS c FROM maidan_threads t
         WHERE t.state = 'open' AND t.tombstoned_at IS NULL
           AND t.assignee_id IS NOT NULL
           AND t.work_started_at IS NOT NULL AND t.work_started_at <= $2
           AND t.assignment_expires_at IS NOT NULL AND t.assignment_expires_at >= $1
           AND NOT EXISTS (
                 SELECT 1 FROM maidan_thread_status s
                 WHERE s.thread_id = t.id
                   AND (s.status <> 'working'
                        OR (s.declared_by = t.assignee_id AND s.declared_at > $2))
               )
           AND NOT EXISTS (
                 SELECT 1 FROM maidan_messages m
                 WHERE m.thread_id = t.id AND m.author_id = t.assignee_id
                   AND m.posted_at > $2
               )",
    )
    .bind(now)
    .bind(progress_before)
    .fetch_one(pool)
    .await?;
    Ok(row.try_get::<i64, _>("c")?)
}
