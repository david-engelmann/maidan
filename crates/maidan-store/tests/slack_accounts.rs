//! The Slack account a member answers questions from, on both backends (Next
//! 61): nothing counts before its holder confirmed, the confirmation belongs to
//! one account and one route, and one account speaks for one member.

use std::time::Duration;

use maidan_store::{prelude::*, run_postgres_migrations, run_sqlite_migrations, StoreError};
use maidan_types::*;
use sqlx::postgres::PgPoolOptions;
use testcontainers::{runners::AsyncRunner, ImageExt};
use testcontainers_modules::postgres::Postgres;
use uuid::Uuid;

enum Db {
    Sqlite(sqlx::SqlitePool),
    Postgres(sqlx::PgPool),
}

impl Db {
    /// Every request was made this much earlier than it was.
    async fn age(&self, by: chrono::Duration) {
        let at = chrono::Utc::now() - by;
        const SQL: &str = "UPDATE maidan_slack_accounts SET requested_at = $1";
        let aged = match self {
            Self::Sqlite(pool) => {
                let set = sqlx::query(SQL).bind(at.to_rfc3339());
                set.execute(pool).await.map(|done| done.rows_affected())
            }
            Self::Postgres(pool) => {
                let set = sqlx::query(SQL).bind(at);
                set.execute(pool).await.map(|done| done.rows_affected())
            }
        };
        assert!(aged.expect("age") > 0);
    }
}

async fn room(store: &dyn Store, name: &str) -> (WorkspaceId, MemberId, MemberId) {
    let workspace_id = store
        .create_workspace(NewWorkspace { name: name.into() })
        .await
        .expect("workspace")
        .id;
    let mut members = Vec::new();
    for handle in ["ada", "eve"] {
        let member = store
            .create_member(NewMember {
                workspace_id,
                handle: handle.into(),
                display_name: None,
                kind: MemberKind::Human,
            })
            .await
            .expect("member");
        members.push(member.id);
    }
    (workspace_id, members[0], members[1])
}

fn slack(user_id: &str) -> SlackUser {
    SlackUser {
        team_id: "T1".into(),
        user_id: user_id.into(),
    }
}

async fn asks(store: &dyn Store, at: WorkspaceId, by: MemberId, slack_user_id: &str) -> Uuid {
    let id = Uuid::now_v7();
    let asked = SlackAccountRequest {
        id,
        slack_user_id: slack_user_id.into(),
    };
    let account = store
        .request_slack_account(at, by, asked)
        .await
        .expect("asked");
    assert_eq!(account.slack_user_id, slack_user_id);
    assert_eq!(account.confirmed_at, None);
    id
}

async fn run_suite(store: &dyn Store, db: &Db) {
    let (home, ada, eve) = room(store, "slack-home").await;
    let (away, zoe, _) = room(store, "slack-away").await;
    let own = InboundScope::Workspace(home);
    let speaks_for = async |at: WorkspaceId, user: SlackUser| {
        store.slack_account_member(at, &user).await.expect("member")
    };

    // Asked for, and not yet anybody's.
    let first = asks(store, home, ada, "U1").await;
    assert_eq!(speaks_for(home, slack("U1")).await, None);
    let soon = SlackAccountRequest {
        id: Uuid::now_v7(),
        slack_user_id: "U2".into(),
    };
    let soon = store.request_slack_account(home, ada, soon).await;
    assert!(
        matches!(soon, Err(StoreError::Conflict(_))),
        "within a minute"
    );

    // Only the account that was asked, only on a route that serves the
    // workspace, and only for the request it was sent.
    for (scope, id, user) in [
        (own, first, "U2"),
        (InboundScope::Workspace(away), first, "U1"),
        (own, Uuid::now_v7(), "U1"),
    ] {
        let confirmed = store.confirm_slack_account(scope, id, &slack(user)).await;
        assert_eq!(confirmed.expect("confirm"), None, "{scope:?} {user}");
    }
    db.age(chrono::Duration::hours(25)).await;
    let late = store.confirm_slack_account(own, first, &slack("U1")).await;
    assert_eq!(late.expect("confirm"), None, "the button ran out");

    // The next request replaces it, and its button is the one that works.
    let second = asks(store, home, ada, "U1").await;
    let old = store.confirm_slack_account(own, first, &slack("U1")).await;
    assert_eq!(old.expect("confirm"), None);
    let instance = InboundScope::Instance(ConnectionSurface::Slack);
    let confirmed = store
        .confirm_slack_account(instance, second, &slack("U1"))
        .await;
    assert_eq!(confirmed.expect("confirm"), Some(ada));
    assert_eq!(speaks_for(home, slack("U1")).await, Some(ada));
    assert_eq!(speaks_for(away, slack("U1")).await, None);
    let elsewhere = SlackUser {
        team_id: "T2".into(),
        ..slack("U1")
    };
    assert_eq!(speaks_for(home, elsewhere).await, None);
    let again = store
        .confirm_slack_account(instance, second, &slack("U1"))
        .await;
    assert_eq!(again.expect("confirm"), None, "a button works once");

    // The same account in another workspace is another matter; for another
    // member of this one it replaces the first.
    let there = asks(store, away, zoe, "U1").await;
    let confirmed = store
        .confirm_slack_account(InboundScope::Workspace(away), there, &slack("U1"))
        .await;
    assert_eq!(confirmed.expect("confirm"), Some(zoe));
    let hers = asks(store, home, eve, "U1").await;
    assert_eq!(speaks_for(home, slack("U1")).await, Some(ada), "asked only");
    let confirmed = store.confirm_slack_account(own, hers, &slack("U1")).await;
    assert_eq!(confirmed.expect("confirm"), Some(eve));
    assert_eq!(speaks_for(home, slack("U1")).await, Some(eve));
    assert_eq!(store.get_slack_account(ada).await.expect("read"), None);
    assert_eq!(speaks_for(away, slack("U1")).await, Some(zoe));

    // A member who may not sign in does not speak from Slack.
    store.freeze_member(eve, ada, None).await.expect("freeze");
    assert_eq!(speaks_for(home, slack("U1")).await, None);
    store.unfreeze_member(eve, ada).await.expect("unfreeze");
    assert_eq!(speaks_for(home, slack("U1")).await, Some(eve));

    // Naming another account drops the confirmed one at once.
    db.age(chrono::Duration::minutes(2)).await;
    asks(store, home, eve, "U3").await;
    assert_eq!(speaks_for(home, slack("U1")).await, None);
    assert!(store.remove_slack_account(eve).await.expect("remove"));
    assert!(!store.remove_slack_account(eve).await.expect("remove"));
}

#[tokio::test]
async fn a_slack_account_speaks_for_whom_it_was_confirmed_sqlite() {
    let pool = maidan_search::sqlite_pool_options()
        .connect("sqlite::memory:")
        .await
        .expect("connect");
    sqlx::query("PRAGMA foreign_keys = ON")
        .execute(&pool)
        .await
        .expect("pragma");
    run_sqlite_migrations(&pool).await.expect("migrate");
    run_suite(&SqliteStore::for_tests(pool.clone()), &Db::Sqlite(pool)).await;
}

#[tokio::test]
async fn a_slack_account_speaks_for_whom_it_was_confirmed_postgres() {
    let container = match Postgres::default()
        .with_name("pgvector/pgvector")
        .with_tag("pg17")
        .start()
        .await
    {
        Ok(c) => c,
        Err(err) => {
            maidan_store::test_support::docker::skip_start_failure(err).await;
            return;
        }
    };
    let host = container.get_host().await.expect("container host");
    let port = container
        .get_host_port_ipv4(5432)
        .await
        .expect("container port");
    let pool = PgPoolOptions::new()
        .max_connections(4)
        .acquire_timeout(Duration::from_secs(15))
        .connect(&format!(
            "postgres://postgres:postgres@{host}:{port}/postgres"
        ))
        .await
        .expect("connect");
    run_postgres_migrations(&pool).await.expect("migrate");
    run_suite(&PostgresStore::for_tests(pool.clone()), &Db::Postgres(pool)).await;
}
