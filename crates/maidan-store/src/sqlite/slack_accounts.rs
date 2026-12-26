//! The Slack account a member answers questions from (Next 61).
//! See the Postgres twin.

use chrono::Utc;
use maidan_types::{
    InboundScope, MemberId, SlackAccount, SlackAccountRequest, SlackUser, WorkspaceId,
    SLACK_CONFIRM_EVERY, SLACK_CONFIRM_TTL,
};
use sqlx::{Row, SqlitePool};
use uuid::Uuid;

use crate::error::StoreError;
use crate::inbound_scope::{self, Bind};

fn row_to_account(row: &sqlx::sqlite::SqliteRow) -> SlackAccount {
    SlackAccount {
        slack_user_id: row.get("slack_user_id"),
        requested_at: row.get("requested_at"),
        confirmed_at: row.get("confirmed_at"),
    }
}

/// Ask to link, in place of whatever the member had linked or asked for.
pub async fn request(
    pool: &SqlitePool,
    workspace_id: WorkspaceId,
    member_id: MemberId,
    asked: SlackAccountRequest,
) -> Result<SlackAccount, StoreError> {
    let now = Utc::now();
    let row = sqlx::query(
        "INSERT INTO maidan_slack_accounts
             (member_id, workspace_id, slack_user_id, request_id, requested_at)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT (member_id) DO UPDATE SET
             slack_user_id = excluded.slack_user_id, request_id = excluded.request_id,
             requested_at = excluded.requested_at, slack_team_id = NULL, confirmed_at = NULL
         WHERE maidan_slack_accounts.requested_at <= ?6
         RETURNING slack_user_id, requested_at, confirmed_at",
    )
    .bind(member_id.0)
    .bind(workspace_id.0)
    .bind(&asked.slack_user_id)
    .bind(asked.id)
    .bind(now.to_rfc3339())
    .bind((now - SLACK_CONFIRM_EVERY).to_rfc3339())
    .fetch_optional(pool)
    .await?;
    row.as_ref().map(row_to_account).ok_or_else(|| {
        StoreError::Conflict("a confirmation was just sent: wait a minute before the next".into())
    })
}

/// Confirm request `request_id`, clicked by `user`. The member it links, or
/// `None` when it is not that account's to confirm, was replaced, ran out, or
/// `scope` does not serve its workspace. A Slack account speaks for one member
/// of a workspace, so the last one confirmed is the one that holds.
pub async fn confirm(
    pool: &SqlitePool,
    scope: InboundScope,
    request_id: Uuid,
    user: &SlackUser,
) -> Result<Option<MemberId>, StoreError> {
    let now = Utc::now();
    let mut tx = super::tx::begin_write(pool).await?;
    let sql = format!(
        "SELECT member_id, workspace_id FROM maidan_slack_accounts
         WHERE request_id = ?1 AND slack_user_id = ?2 AND confirmed_at IS NULL
           AND requested_at > ?3 AND {}",
        inbound_scope::clause(scope, "workspace_id", "?4")
    );
    let query = sqlx::query(&sql)
        .bind(request_id)
        .bind(&user.user_id)
        .bind((now - SLACK_CONFIRM_TTL).to_rfc3339());
    let query = match inbound_scope::bind(scope) {
        Bind::Workspace(id) => query.bind(id),
        Bind::Secret(name) => query.bind(name),
    };
    let Some(row) = query.fetch_optional(&mut *tx).await? else {
        return Ok(None);
    };
    let member_id = MemberId(row.get("member_id"));
    sqlx::query(
        "DELETE FROM maidan_slack_accounts
         WHERE workspace_id = ?1 AND slack_user_id = ?2 AND confirmed_at IS NOT NULL",
    )
    .bind(row.get::<Uuid, _>("workspace_id"))
    .bind(&user.user_id)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "UPDATE maidan_slack_accounts SET confirmed_at = ?2, slack_team_id = ?3
         WHERE member_id = ?1",
    )
    .bind(member_id.0)
    .bind(now.to_rfc3339())
    .bind(&user.team_id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Some(member_id))
}

pub async fn get(
    pool: &SqlitePool,
    member_id: MemberId,
) -> Result<Option<SlackAccount>, StoreError> {
    let row = sqlx::query(
        "SELECT slack_user_id, requested_at, confirmed_at FROM maidan_slack_accounts
         WHERE member_id = ?1",
    )
    .bind(member_id.0)
    .fetch_optional(pool)
    .await?;
    Ok(row.as_ref().map(row_to_account))
}

/// Whether there was one to remove.
pub async fn remove(pool: &SqlitePool, member_id: MemberId) -> Result<bool, StoreError> {
    let gone = sqlx::query("DELETE FROM maidan_slack_accounts WHERE member_id = ?1")
        .bind(member_id.0)
        .execute(pool)
        .await?;
    Ok(gone.rows_affected() > 0)
}

/// The person `user` answers as in `workspace_id`: a confirmed account of a
/// member who may still sign in.
pub async fn member(
    pool: &SqlitePool,
    workspace_id: WorkspaceId,
    user: &SlackUser,
) -> Result<Option<MemberId>, StoreError> {
    let member: Option<Uuid> = sqlx::query_scalar(
        "SELECT a.member_id FROM maidan_slack_accounts a
         JOIN maidan_members m ON m.id = a.member_id AND m.workspace_id = a.workspace_id
         WHERE a.workspace_id = ?1 AND a.slack_user_id = ?2 AND a.slack_team_id = ?3
           AND a.confirmed_at IS NOT NULL
           AND m.tombstoned_at IS NULL AND m.kind = 'human'
           AND NOT EXISTS (SELECT 1 FROM maidan_scim_users s
                           WHERE s.member_id = m.id AND NOT s.active)
           AND NOT EXISTS (SELECT 1 FROM maidan_member_freezes f WHERE f.member_id = m.id)",
    )
    .bind(workspace_id.0)
    .bind(&user.user_id)
    .bind(&user.team_id)
    .fetch_optional(pool)
    .await?;
    Ok(member.map(MemberId))
}
