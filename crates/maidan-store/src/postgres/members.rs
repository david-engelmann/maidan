use chrono::{DateTime, Duration, Utc};
use maidan_types::{Event, Member, MemberId, MemberKind, NewMember, StoredEvent, WorkspaceId};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::error::StoreError;
use crate::postgres::events;

pub async fn create(pool: &PgPool, new: NewMember) -> Result<Member, StoreError> {
    let mut conn = pool.acquire().await?;
    create_on(&mut conn, new).await
}

pub(crate) async fn create_on(
    conn: &mut sqlx::PgConnection,
    new: NewMember,
) -> Result<Member, StoreError> {
    let id = Uuid::now_v7();
    let row = sqlx::query(
        "INSERT INTO maidan_members (id, workspace_id, handle, display_name, kind)
         VALUES ($1, $2, $3, $4, $5)
         RETURNING id, workspace_id, handle, display_name, kind, created_at, updated_at, tombstoned_at",
    )
    .bind(id)
    .bind(new.workspace_id.0)
    .bind(&new.handle)
    .bind(new.display_name.as_deref())
    .bind(new.kind.as_str())
    .fetch_one(&mut *conn)
    .await
    .map_err(map_member_err)?;
    row_to_member(&row)
}

/// Insert a member and append its `MemberJoined` event in one transaction — see
/// the SQLite twin.
pub async fn create_with_event(
    pool: &PgPool,
    new: NewMember,
) -> Result<(Member, StoredEvent), StoreError> {
    let id = Uuid::now_v7();
    let workspace_id = new.workspace_id;
    let mut tx = pool.begin().await?;
    let row = sqlx::query(
        "INSERT INTO maidan_members (id, workspace_id, handle, display_name, kind)
         VALUES ($1, $2, $3, $4, $5)
         RETURNING id, workspace_id, handle, display_name, kind, created_at, updated_at, tombstoned_at",
    )
    .bind(id)
    .bind(new.workspace_id.0)
    .bind(&new.handle)
    .bind(new.display_name.as_deref())
    .bind(new.kind.as_str())
    .fetch_one(&mut *tx)
    .await
    .map_err(map_member_err)?;
    let member = row_to_member(&row)?;
    let event = Event::MemberJoined {
        occurred_at: Utc::now(),
        workspace_id,
        member: member.clone(),
    };
    let stored = events::append_in_tx(&mut tx, &event).await?;
    tx.commit().await?;
    Ok((member, stored))
}

/// Insert an agent member, its first token and both audit rows, and append
/// its `MemberJoined` event, in one transaction.
pub async fn create_agent_with_token(
    pool: &PgPool,
    new: crate::store::NewAgentWithToken,
    member_audit: crate::AuditFor<Member>,
    token_audit: crate::AuditFor<maidan_types::ApiToken>,
) -> Result<crate::store::CreatedAgent, StoreError> {
    let workspace_id = new.workspace_id;
    let mut tx = pool.begin().await?;
    let member = create_on(
        &mut tx,
        NewMember {
            workspace_id,
            handle: new.handle,
            display_name: new.display_name,
            kind: MemberKind::Agent,
        },
    )
    .await?;
    let event = events::append_in_tx(
        &mut tx,
        &Event::MemberJoined {
            occurred_at: Utc::now(),
            workspace_id,
            member: member.clone(),
        },
    )
    .await?;
    super::audit::append_scoped(&mut tx, member.workspace_id, member_audit(&member))
        .await
        .inspect_err(|_| crate::attribution::count_audit_write_failure())?;
    let token = super::tokens::create_on(
        &mut tx,
        maidan_types::NewApiToken {
            workspace_id,
            member_id: member.id,
            app_installation_id: None,
            token_hash: new.token_hash,
            label: new.token_label,
            capabilities: new.capabilities,
            expires_at: new.expires_at,
        },
    )
    .await?;
    super::audit::append_scoped(&mut tx, token.workspace_id, token_audit(&token))
        .await
        .inspect_err(|_| crate::attribution::count_audit_write_failure())?;
    tx.commit().await?;
    Ok(crate::store::CreatedAgent {
        member,
        token,
        event,
    })
}

/// `NotFound` unless `member_id` names a member of `workspace_id`. A request
/// naming a member is refused the same way whether the id names no member or
/// another workspace's: left to the foreign key, the first answered 500 and
/// the second was accepted.
pub(crate) async fn ensure_in_workspace(
    conn: &mut sqlx::PgConnection,
    workspace_id: WorkspaceId,
    member_id: MemberId,
) -> Result<(), StoreError> {
    sqlx::query("SELECT 1 FROM maidan_members WHERE id = $1 AND workspace_id = $2")
        .bind(member_id.0)
        .bind(workspace_id.0)
        .fetch_optional(conn)
        .await?
        .map(|_| ())
        .ok_or(StoreError::NotFound)
}

pub async fn get(pool: &PgPool, id: MemberId) -> Result<Member, StoreError> {
    let row = sqlx::query(
        "SELECT id, workspace_id, handle, display_name, kind, created_at, updated_at, tombstoned_at
         FROM maidan_members WHERE id = $1",
    )
    .bind(id.0)
    .fetch_optional(pool)
    .await?
    .ok_or(StoreError::NotFound)?;
    row_to_member(&row)
}

/// Set a member's display name, or clear it when `None`, and append
/// `MemberDisplayNameChanged` in the same transaction — see the SQLite twin.
/// `NotFound` when the id names no member.
pub(crate) async fn set_display_name_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    id: MemberId,
    display_name: Option<&str>,
) -> Result<(Member, StoredEvent), StoreError> {
    let row = sqlx::query(
        "UPDATE maidan_members SET display_name = $1, updated_at = NOW() WHERE id = $2
         RETURNING id, workspace_id, handle, display_name, kind, created_at, updated_at, tombstoned_at",
    )
    .bind(display_name)
    .bind(id.0)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(StoreError::NotFound)?;
    let member = row_to_member(&row)?;
    let stored = events::append_in_tx(
        tx,
        &Event::MemberDisplayNameChanged {
            occurred_at: Utc::now(),
            workspace_id: member.workspace_id,
            member_id: member.id,
            display_name: member.display_name.clone(),
        },
    )
    .await?;
    Ok((member, stored))
}

/// The workspace's member with this handle, ignoring case. `Alice` and
/// `alice` are the same handle. A tombstoned member is `NotFound`.
pub async fn get_by_handle(
    pool: &PgPool,
    workspace_id: WorkspaceId,
    handle: &str,
) -> Result<Member, StoreError> {
    let row = sqlx::query(
        "SELECT id, workspace_id, handle, display_name, kind, created_at, updated_at, tombstoned_at
         FROM maidan_members
         WHERE workspace_id = $1 AND lower(handle) = lower($2) AND tombstoned_at IS NULL",
    )
    .bind(workspace_id.0)
    .bind(handle)
    .fetch_optional(pool)
    .await?
    .ok_or(StoreError::NotFound)?;
    row_to_member(&row)
}

pub async fn list(pool: &PgPool, workspace_id: WorkspaceId) -> Result<Vec<Member>, StoreError> {
    let rows = sqlx::query(
        "SELECT id, workspace_id, handle, display_name, kind, created_at, updated_at, tombstoned_at
         FROM maidan_members WHERE workspace_id = $1 ORDER BY handle ASC",
    )
    .bind(workspace_id.0)
    .fetch_all(pool)
    .await?;
    rows.iter().map(row_to_member).collect()
}

/// Change a member's handle — see the SQLite twin.
pub(crate) async fn rename_on(
    conn: &mut sqlx::PgConnection,
    workspace_id: WorkspaceId,
    member_id: MemberId,
    handle: &str,
) -> Result<bool, StoreError> {
    let done = sqlx::query(
        "UPDATE maidan_members SET handle = $1, updated_at = NOW() WHERE id = $2 AND workspace_id = $3",
    )
    .bind(handle)
    .bind(member_id.0)
    .bind(workspace_id.0)
    .execute(&mut *conn)
    .await
    .map_err(map_member_err)?;
    Ok(done.rows_affected() > 0)
}

fn map_member_err(err: sqlx::Error) -> StoreError {
    if let sqlx::Error::Database(ref db) = err
        && db.is_unique_violation()
    {
        return StoreError::Conflict("handle already exists in workspace".into());
    }
    StoreError::Database(err)
}

fn row_to_member(row: &sqlx::postgres::PgRow) -> Result<Member, StoreError> {
    let kind_str: String = row.get("kind");
    let kind = match kind_str.as_str() {
        "human" => MemberKind::Human,
        "agent" => MemberKind::Agent,
        other => {
            return Err(StoreError::InvalidInput(format!(
                "unknown member kind: {other}"
            )));
        }
    };
    Ok(Member {
        id: MemberId(row.get::<Uuid, _>("id")),
        workspace_id: WorkspaceId(row.get::<Uuid, _>("workspace_id")),
        handle: row.get("handle"),
        display_name: row.get("display_name"),
        kind,
        created_at: row.get::<DateTime<Utc>, _>("created_at"),
        updated_at: row.get::<DateTime<Utc>, _>("updated_at"),
        tombstoned_at: row.get::<Option<DateTime<Utc>>, _>("tombstoned_at"),
    })
}

/// Hold `member_id` out of `claim_next` until `until`, on the transaction of
/// the release that said so ([`crate::claim_next::out_of_capacity`]). A time
/// the member named replaces the one it had, so it can correct itself; the
/// default for a release that named none never cuts a longer hold short, since
/// a second run of the same member may know less than the first.
pub(crate) async fn hold_for_capacity_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    member_id: MemberId,
    until: Option<DateTime<Utc>>,
) -> Result<(), StoreError> {
    let default = Duration::seconds(maidan_types::NO_CAPACITY_DEFAULT_SECS);
    sqlx::query(
        "UPDATE maidan_members SET no_capacity_until = $2
         WHERE id = $1 AND NOT ($3 AND no_capacity_until IS NOT NULL
                                AND no_capacity_until > $2)",
    )
    .bind(member_id.0)
    .bind(until.unwrap_or_else(|| crate::clock::db_now() + default))
    .bind(until.is_none())
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Lock `member_id`'s row before a transaction that may change its capacity
/// hold locks a thread. SCIM deactivation updates the member and then
/// releases its threads, so the other order can deadlock with it. A direct
/// claim passes `held_only`: with no hold to end it takes no lock, and
/// `false` tells it so.
pub(crate) async fn lock_capacity_hold_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    member_id: MemberId,
    held_only: bool,
) -> Result<bool, StoreError> {
    let locked = sqlx::query(
        "SELECT 1 FROM maidan_members
         WHERE id = $1 AND (NOT $2 OR no_capacity_until IS NOT NULL)
         FOR NO KEY UPDATE",
    )
    .bind(member_id.0)
    .bind(held_only)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(locked.is_some())
}

/// End `member_id`'s capacity hold, on the transaction of a direct claim it
/// won: a member that takes work by name says it can work again.
pub(crate) async fn end_capacity_hold_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    member_id: MemberId,
) -> Result<(), StoreError> {
    sqlx::query(
        "UPDATE maidan_members SET no_capacity_until = NULL
         WHERE id = $1 AND no_capacity_until IS NOT NULL",
    )
    .bind(member_id.0)
    .execute(&mut **tx)
    .await?;
    Ok(())
}
