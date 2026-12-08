//! Operator CLI for Maidan.

#![deny(unsafe_code)]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Context;
use clap::{Parser, Subcommand};
use maidan_artifacts::LocalFsStore;
use maidan_auth::{resolve_bearer, AuthContext};
use maidan_bus::InMemoryBus;
use maidan_mcp::{run_stdio, McpServer};
use maidan_search::{EmbeddingHandler, Indexer, PostgresSearch, Search, SqliteSearch};
use maidan_store::{
    run_postgres_migrations, run_sqlite_migrations, Dialect, PostgresStore, SqliteStore, Store,
};
use sqlx::postgres::PgPoolOptions;

#[derive(Parser)]
#[command(name = "maidan", version = version(), about = "Maidan operator CLI")]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

/// Build the CLI release version from the tag injected by the release job.
/// Local builds retain the workspace package version.
fn version() -> &'static str {
    option_env!("MAIDAN_VERSION").unwrap_or(env!("CARGO_PKG_VERSION"))
}

// Every `DATABASE_URL` argument sets `hide_env_values`: clap otherwise prints
// the variable's current value, password and all, in `--help`.
#[derive(Subcommand)]
enum Commands {
    /// MCP JSON-RPC over stdin/stdout (line-delimited).
    #[command(name = "mcp-stdio")]
    McpStdio {
        #[arg(
            long,
            env = "DATABASE_URL",
            hide_env_values = true,
            default_value = "sqlite::memory:"
        )]
        database_url: String,
        #[arg(
            long,
            env = "ARTIFACT_LOCALFS_ROOT",
            default_value = "./.local/artifacts"
        )]
        artifact_root: PathBuf,
        /// Embedding model provider, the same names as `reindex-embeddings`
        /// and the server. `hash-v1` is local. `openai-compatible` reads
        /// `MAIDAN_EMBEDDING_ENDPOINT`, `MAIDAN_EMBEDDING_MODEL` and the other
        /// `MAIDAN_EMBEDDING_*` variables. An unknown name fails at startup.
        #[arg(long, env = "MAIDAN_EMBEDDING_PROVIDER", default_value = "hash-v1")]
        embedding_provider: String,
    },
    /// Re-embed all live messages for the configured provider model.
    #[command(name = "reindex-embeddings")]
    ReindexEmbeddings {
        #[arg(
            long,
            env = "DATABASE_URL",
            hide_env_values = true,
            default_value = "sqlite::memory:"
        )]
        database_url: String,
        #[arg(long, env = "MAIDAN_EMBEDDING_PROVIDER", default_value = "hash-v1")]
        embedding_provider: String,
        #[arg(long)]
        workspace_id: Option<uuid::Uuid>,
    },
    /// Report copies of withdrawn messages' words still held outside the
    /// sealed event log: message rows, earlier versions, unsealed payloads,
    /// queued webhook, egress or mail copies, search entries and embeddings.
    /// Exits non-zero when it finds any. Reads only; run it against a migrated
    /// database.
    #[command(name = "verify-shredding")]
    VerifyShredding {
        #[arg(long, env = "DATABASE_URL", hide_env_values = true)]
        database_url: String,
        /// Check one workspace instead of all of them.
        #[arg(long)]
        workspace_id: Option<uuid::Uuid>,
    },
    /// Rotate a workspace's key: retire it, make a new one, move the
    /// workspace's message keys under the new key, and destroy the old one.
    /// No sealed message is rewritten. Run it with the server's database and
    /// the server's `MAIDAN_CONTENT_KEK`.
    #[command(name = "rotate-workspace-key")]
    RotateWorkspaceKey {
        #[arg(long, env = "DATABASE_URL", hide_env_values = true)]
        database_url: String,
        #[arg(long)]
        workspace_id: uuid::Uuid,
    },
    /// One-time first-admin bootstrap: create the initial workspace, an admin
    /// member, and an admin bearer token (printed once). Refuses if the database
    /// already has a workspace. This is how a production deployment gets its
    /// first admin: release builds have no bootstrap HTTP routes.
    Init {
        #[arg(
            long,
            env = "DATABASE_URL",
            hide_env_values = true,
            default_value = "sqlite::memory:"
        )]
        database_url: String,
        /// Name for the initial workspace.
        #[arg(long, default_value = "maidan")]
        workspace: String,
        /// Handle for the initial admin member.
        #[arg(long, default_value = "admin")]
        admin_handle: String,
    },
}

/// Same refusal as the server: a misspelt `MAIDAN_*` variable configures
/// nothing, so it is named before clap or tracing run. `MAIDAN_ALLOW_UNKNOWN_ENV=1`
/// starts anyway and the names are logged.
fn unknown_env() -> anyhow::Result<Vec<maidan_env::UnknownVar>> {
    let unknown = maidan_env::unknown_vars(
        std::env::vars_os().map(|(name, _)| name.to_string_lossy().into_owned()),
        std::env::var_os("KUBERNETES_SERVICE_HOST").is_some(),
    );
    let allow = std::env::var(maidan_env::ALLOW_UNKNOWN_ENV).as_deref() == Ok("1");
    if !unknown.is_empty() && !allow {
        anyhow::bail!(
            "unknown environment variable(s): {}. Fix the name, or set {}=1 to start anyway.",
            maidan_env::describe(&unknown),
            maidan_env::ALLOW_UNKNOWN_ENV,
        );
    }
    Ok(unknown)
}

fn main() -> anyhow::Result<()> {
    // Before any client is built: reqwest falls back to ring, which has no
    // ML-KEM, when no default is installed. The server installs the same
    // provider (`maidan_server::tls`); Err means one is already installed.
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    // Before the runtime starts a thread that could read the environment while
    // it is written, and before clap reads `DATABASE_URL` from it.
    // SAFETY: no runtime or other thread has started yet.
    #[allow(unsafe_code)] // edition 2024 makes env writes unsafe; no thread yet
    unsafe { maidan_env::load_secret_files() }.context("read secret files")?;
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("start the async runtime")?
        .block_on(run())
}

async fn run() -> anyhow::Result<()> {
    let unknown_env = unknown_env()?;
    // Logs go to stderr. stdout is the command's output, and for `mcp-stdio` it
    // is the protocol itself, where any line that is not a JSON-RPC message
    // breaks the client.
    tracing_subscriber::fmt()
        .with_env_filter(std::env::var("MAIDAN_LOG").unwrap_or_else(|_| "info,sqlx=warn".into()))
        .with_target(false)
        .with_writer(std::io::stderr)
        .init();
    if !unknown_env.is_empty() {
        tracing::warn!(
            unknown = %maidan_env::describe(&unknown_env),
            "starting with unknown MAIDAN_* environment variables ({}=1)",
            maidan_env::ALLOW_UNKNOWN_ENV,
        );
    }

    let cli = Cli::parse();
    match cli.command {
        Commands::McpStdio {
            database_url,
            artifact_root,
            embedding_provider,
        } => run_mcp_stdio(&database_url, &artifact_root, &embedding_provider).await,
        Commands::ReindexEmbeddings {
            database_url,
            embedding_provider,
            workspace_id,
        } => run_reindex_embeddings(&database_url, &embedding_provider, workspace_id).await,
        Commands::VerifyShredding {
            database_url,
            workspace_id,
        } => run_verify_shredding(&database_url, workspace_id).await,
        Commands::RotateWorkspaceKey {
            database_url,
            workspace_id,
        } => run_rotate_workspace_key(&database_url, workspace_id).await,
        Commands::Init {
            database_url,
            workspace,
            admin_handle,
        } => run_init(&database_url, &workspace, &admin_handle).await,
    }
}

/// Every SQLite pool the CLI opens: through `maidan_search`'s pool options,
/// so each connection loads sqlite-vec and gets the per-connection PRAGMAs
/// (#1614). A bare sqlx pool lacks `vec_distance_cosine`.
async fn connect_sqlite(database_url: &str, max: u32) -> anyhow::Result<sqlx::SqlitePool> {
    maidan_search::sqlite_pool_options()
        .max_connections(max)
        .connect(database_url)
        .await
        .context("connect sqlite")
}

/// Connect, migrate and open the store with the content keyring.
async fn open_store(
    database_url: &str,
    content_keys: Arc<maidan_types::ContentKeyring>,
) -> anyhow::Result<Arc<dyn Store>> {
    let dialect = Dialect::from_url(database_url).context("detect dialect")?;
    Ok(match dialect {
        Dialect::Sqlite => {
            let pool =
                connect_sqlite(database_url, maidan_store::DEFAULT_SQLITE_MAX_CONNECTIONS).await?;
            maidan_store::configure_sqlite_pool(&pool)
                .await
                .context("configure sqlite pragmas")?;
            run_sqlite_migrations(&pool)
                .await
                .context("migrate sqlite")?;
            Arc::new(SqliteStore::new(pool, content_keys))
        }
        Dialect::Postgres => {
            let pool = PgPoolOptions::new()
                .max_connections(4)
                .connect(database_url)
                .await
                .context("connect postgres")?;
            run_postgres_migrations(&pool)
                .await
                .context("migrate postgres")?;
            Arc::new(PostgresStore::new(pool, content_keys))
        }
    })
}

async fn run_rotate_workspace_key(
    database_url: &str,
    workspace_id: uuid::Uuid,
) -> anyhow::Result<()> {
    let content_keys = content_keyring().await?;
    let store = open_store(database_url, content_keys).await?;
    let workspace = store
        .get_workspace(maidan_types::WorkspaceId(workspace_id))
        .await
        .context("find the workspace")?;
    let (retired, active) = store
        .rotate_workspace_key(workspace.id)
        .await
        .context("rotate the workspace key")?;
    store
        .append_audit(maidan_types::NewAuditEvent {
            scope: maidan_types::AuditScope::Workspace(workspace.id),
            actor_id: None,
            action: "workspace_key.rotate".into(),
            target_kind: Some("workspace_key".into()),
            target_id: Some(active),
            metadata: serde_json::json!({ "retired": retired, "active": active, "via": "cli" }),
        })
        .await
        .context("audit the rotation")?;
    // The rotation is done once its data keys have moved and the old key is
    // destroyed, which is what the rewrap pass does.
    let mut moved = 0u64;
    loop {
        let pass = store.rewrap_content_keys(500).await.context("rewrap")?;
        moved += pass.changed;
        if pass.changed == 0 {
            if pass.skipped > 0 {
                anyhow::bail!(
                    "{} key rows the custody refused were left on their old keys; rerun once it allows them",
                    pass.skipped
                );
            }
            break;
        }
    }
    match retired {
        Some(retired) => println!(
            "workspace {} ({}): key {retired} retired and destroyed, key {active} active; {moved} key rows moved",
            workspace.name, workspace.id.0
        ),
        None => println!(
            "workspace {} ({}): it had no key; key {active} active; {moved} key rows moved",
            workspace.name, workspace.id.0
        ),
    }
    Ok(())
}

/// A blank workspace name or admin handle must fail before any connection
/// is opened. The store inserts whatever string it is given.
fn reject_blank_identity(workspace_name: &str, admin_handle: &str) -> anyhow::Result<()> {
    if workspace_name.trim().is_empty() {
        anyhow::bail!("workspace name must not be empty");
    }
    if admin_handle.trim().is_empty() {
        anyhow::bail!("admin handle must not be empty");
    }
    Ok(())
}

async fn run_init(
    database_url: &str,
    workspace_name: &str,
    admin_handle: &str,
) -> anyhow::Result<()> {
    reject_blank_identity(workspace_name, admin_handle)?;
    // Before touching the database: a missing KEK refuses with nothing written.
    let content_keys = content_keyring().await?;
    let store = open_store(database_url, content_keys).await?;

    // Init is a one-time bootstrap: refuse if the store is already populated so it
    // can never clobber an existing deployment or mint a second root token.
    let existing = store.count_workspaces().await.context("count workspaces")?;
    if existing > 0 {
        anyhow::bail!(
            "refusing to init: the database already has {existing} workspace(s). \
             `maidan init` is a one-time first-admin bootstrap; mint further tokens via the API."
        );
    }

    let (workspace, _) = store
        .create_workspace_with_event(maidan_types::NewWorkspace {
            name: workspace_name.to_string(),
        })
        .await
        .context("create workspace")?;
    let (member, _) = store
        .create_member_with_event(maidan_types::NewMember {
            workspace_id: workspace.id,
            handle: admin_handle.to_string(),
            display_name: None,
            kind: maidan_types::MemberKind::Human,
        })
        .await
        .context("create admin member")?;

    let secret = maidan_auth::TokenSecret::generate();
    // The unaudited `create_api_token` exists only under maidan-store's
    // `test-support` feature (D-A), so the bootstrap mint is audited too.
    let actor = member.id;
    store
        .create_api_token_audited(
            maidan_types::NewApiToken {
                workspace_id: workspace.id,
                member_id: member.id,
                app_installation_id: None,
                token_hash: maidan_auth::hash_secret(secret.as_str()),
                label: Some("maidan init (admin)".to_string()),
                capabilities: maidan_auth::capability::all(),
                expires_at: None,
            },
            Box::new(move |record| maidan_types::NewAuditEvent {
                scope: maidan_types::AuditScope::Workspace(record.workspace_id),
                actor_id: Some(actor),
                action: "token.mint".into(),
                target_kind: Some("api_token".into()),
                target_id: Some(record.id.0),
                metadata: serde_json::json!({
                    "workspace_id": record.workspace_id.0,
                    "subject_member_id": record.member_id.0,
                    "capabilities": record.capabilities.clone(),
                    "source": "maidan-init",
                }),
            }),
        )
        .await
        .context("mint admin token")?;

    // The secret goes to stdout (logs go to stderr); it is shown exactly once.
    println!();
    println!("Maidan initialized.");
    println!("  workspace: {}  ({})", workspace.name, workspace.id.0);
    println!("  admin:     {}  ({})", member.handle, member.id.0);
    println!();
    println!("Admin bearer token (shown once — save it now):");
    println!();
    println!("    {}", secret.as_str());
    println!();
    println!("Send it as `Authorization: Bearer <token>`. It holds all capabilities;");
    println!("mint narrower per-agent tokens from it via the API. Do not run init again.");
    Ok(())
}

/// The caller `mcp-stdio` serves as: the token in `MAIDAN_MCP_TOKEN`, with
/// exactly its capabilities.
///
/// `mcp-stdio` hosts the server itself: it opens the database and answers tool
/// calls over the pipe, checking each against this one caller, so the caller
/// *is* the authorization. There is no tokenless mode: a token is minted with
/// `maidan init` (or the token API), and an empty variable counts as unset.
async fn resolve_stdio_auth(store: &dyn Store) -> anyhow::Result<AuthContext> {
    let token = std::env::var("MAIDAN_MCP_TOKEN")
        .ok()
        .filter(|token| !token.is_empty())
        .context(
            "no MAIDAN_MCP_TOKEN. Mint one with `maidan init` (or the token API) and set it",
        )?;
    resolve_bearer(store, &token)
        .await
        .context("resolve MAIDAN_MCP_TOKEN")
}

/// The same content keyring the server uses, so messages written here are
/// sealed under keys the server can unwrap.
async fn content_keyring() -> anyhow::Result<Arc<maidan_types::ContentKeyring>> {
    let production = std::env::var("MAIDAN_ENV").as_deref() == Ok("production");
    maidan_store::content_keyring::from_env(production)
        .await
        .map(Arc::new)
        .map_err(anyhow::Error::msg)
}

/// Highest search-event id strictly after `start`. `Some(0)` means nothing
/// newer needs projecting, so the caller must not wait for the old cursor.
/// `None` means the deadline passed mid-walk. The deadline is checked before
/// every query, and the caller polls the probe with no further reads.
async fn highest_search_event_id(
    store: &dyn Store,
    start: i64,
    deadline: tokio::time::Instant,
) -> anyhow::Result<Option<i64>> {
    let mut after = start;
    let mut highest: Option<i64> = None;
    loop {
        if tokio::time::Instant::now() >= deadline {
            return Ok(None);
        }
        match store
            .oldest_event_after_of_kinds(after, maidan_types::SEARCH_PROJECTOR_KINDS)
            .await
            .context("read search events")?
        {
            Some((id, _)) => {
                highest = Some(id);
                after = id;
            }
            None => return Ok(Some(highest.unwrap_or(0))),
        }
    }
}

/// `mcp-stdio` used to drop the indexer the moment stdin closed, which aborted
/// an embed still in flight. Wait until the projector has handled message
/// events posted after the search cursor, or two seconds, whichever comes first.
async fn wait_for_search_projection(
    store: &dyn Store,
    processed_log_id: &std::sync::atomic::AtomicI64,
    deadline: tokio::time::Instant,
) {
    use std::sync::atomic::Ordering;
    let start = processed_log_id.load(Ordering::Relaxed).max(
        store
            .tap_cursor(maidan_search::SEARCH_TAP_SURFACE)
            .await
            .unwrap_or(0),
    );
    let target = match highest_search_event_id(store, start, deadline).await {
        Ok(Some(id)) => id,
        Ok(None) => {
            tracing::warn!("search event walk timed out before mcp-stdio exit");
            return;
        }
        Err(err) => {
            tracing::warn!(
                error = %err,
                "could not read search events before mcp-stdio exit"
            );
            return;
        }
    };
    loop {
        if processed_log_id.load(Ordering::Relaxed) >= target {
            return;
        }
        if tokio::time::Instant::now() >= deadline {
            tracing::warn!(
                processed = processed_log_id.load(Ordering::Relaxed),
                target,
                "search indexer still behind at mcp-stdio exit"
            );
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
}

async fn run_mcp_stdio(
    database_url: &str,
    artifact_root: &Path,
    embedding_provider_name: &str,
) -> anyhow::Result<()> {
    // A bad provider name fails before the database is opened, same as
    // `reindex-embeddings`.
    let embedding_provider =
        maidan_search::provider_from_name(embedding_provider_name).context("embedding provider")?;
    let content_keys = content_keyring().await?;
    let dialect = Dialect::from_url(database_url).context("detect dialect")?;
    let (store, search) = match dialect {
        Dialect::Sqlite => {
            let pool = connect_sqlite(database_url, 4).await?;
            maidan_store::configure_sqlite_pool(&pool)
                .await
                .context("configure sqlite pragmas")?;
            run_sqlite_migrations(&pool)
                .await
                .context("migrate sqlite")?;
            let store: Arc<dyn Store> = Arc::new(SqliteStore::new(pool.clone(), content_keys));
            let search: Arc<dyn Search> = Arc::new(SqliteSearch::new(pool));
            (store, search)
        }
        Dialect::Postgres => {
            let pool = PgPoolOptions::new()
                .max_connections(4)
                .connect(database_url)
                .await
                .context("connect postgres")?;
            run_postgres_migrations(&pool)
                .await
                .context("migrate postgres")?;
            let store: Arc<dyn Store> = Arc::new(PostgresStore::new(pool.clone(), content_keys));
            let search: Arc<dyn Search> = Arc::new(PostgresSearch::new(pool));
            (store, search)
        }
    };

    let artifacts = Arc::new(LocalFsStore::new(artifact_root.to_path_buf()));

    let auth = resolve_stdio_auth(store.as_ref()).await?;

    search
        .ensure_model(embedding_provider.as_ref())
        .await
        .context("register embedding model")?;
    let bus = Arc::new(InMemoryBus::with_capacity(256));
    let indexer_handler: Arc<dyn maidan_search::EventHandler> = Arc::new(EmbeddingHandler::new(
        store.clone(),
        search.clone(),
        embedding_provider.clone(),
    ));
    // The caller keeps `processed_log_id`. The handle does not expose it, and
    // dropping the handle aborts the task before an in-flight embed finishes.
    let processed_log_id = Arc::new(std::sync::atomic::AtomicI64::new(0));
    let indexer = Indexer::new(bus.clone(), indexer_handler)
        .with_log(store.clone())
        .spawn_with_probes(
            Arc::new(std::sync::atomic::AtomicI64::new(0)),
            processed_log_id.clone(),
        );
    // Without this a stdio session's `serverInfo` reports the workspace
    // package version (0.0.0), not the release the binary was built as.
    let server = McpServer::new(store.clone(), artifacts, search, embedding_provider)
        .with_event_bus(bus)
        .with_server_version(version());
    let joined = tokio::task::spawn_blocking(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .context("stdio runtime")?;
        rt.block_on(run_stdio(&server, &auth))
            .map_err(anyhow::Error::from)
    })
    .await;
    // One budget for the walk, the wait, and shutdown. A remote embedder's
    // own timeout is longer than this, and shutdown must not outlive it.
    let drain_deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
    wait_for_search_projection(store.as_ref(), &processed_log_id, drain_deadline).await;
    let remaining = drain_deadline.saturating_duration_since(tokio::time::Instant::now());
    if tokio::time::timeout(remaining, indexer.shutdown())
        .await
        .is_err()
    {
        tracing::warn!("timed out waiting for search indexer shutdown at mcp-stdio exit");
    }
    joined.context("stdio task join")?.context("mcp stdio")?;
    Ok(())
}

async fn run_reindex_embeddings(
    database_url: &str,
    provider_name: &str,
    workspace_id: Option<uuid::Uuid>,
) -> anyhow::Result<()> {
    let provider =
        maidan_search::provider_from_name(provider_name).context("embedding provider")?;
    let workspace = workspace_id.map(maidan_types::WorkspaceId);
    let dialect = Dialect::from_url(database_url).context("detect dialect")?;
    let report = match dialect {
        Dialect::Sqlite => {
            let pool = connect_sqlite(database_url, 4).await?;
            maidan_store::configure_sqlite_pool(&pool)
                .await
                .context("configure sqlite pragmas")?;
            run_sqlite_migrations(&pool)
                .await
                .context("migrate sqlite")?;
            let search: Arc<dyn Search> = Arc::new(SqliteSearch::new(pool.clone()));
            maidan_search::reindex_sqlite(&pool, search.as_ref(), &provider, workspace, None)
                .await
                .context("reindex")?
        }
        Dialect::Postgres => {
            let pool = PgPoolOptions::new()
                .max_connections(4)
                .connect(database_url)
                .await
                .context("connect postgres")?;
            run_postgres_migrations(&pool)
                .await
                .context("migrate postgres")?;
            let search: Arc<dyn Search> = Arc::new(PostgresSearch::new(pool.clone()));
            maidan_search::reindex_postgres(&pool, search.as_ref(), &provider, workspace, None)
                .await
                .context("reindex")?
        }
    };
    println!(
        "reindex complete: processed={} failed={}",
        report.processed, report.failed
    );
    if report.failed > 0 {
        anyhow::bail!(
            "reindex incomplete: {} message(s) failed to embed",
            report.failed
        );
    }
    Ok(())
}

async fn run_verify_shredding(
    database_url: &str,
    workspace_id: Option<uuid::Uuid>,
) -> anyhow::Result<()> {
    let workspace = workspace_id.map(maidan_types::WorkspaceId);
    let residue = match Dialect::from_url(database_url).context("detect dialect")? {
        Dialect::Sqlite => {
            let pool = connect_sqlite(database_url, 1).await?;
            maidan_store::configure_sqlite_pool(&pool)
                .await
                .context("configure sqlite pragmas")?;
            maidan_store::find_shred_residue_sqlite(&pool, workspace).await
        }
        Dialect::Postgres => {
            let pool = PgPoolOptions::new()
                .max_connections(1)
                .connect(database_url)
                .await
                .context("connect postgres")?;
            maidan_store::find_shred_residue_postgres(&pool, workspace).await
        }
    }
    .context("check shredded messages")?;
    for found in &residue {
        println!(
            "residue: workspace={} subject={} table={}",
            found.workspace_id.0, found.subject, found.table
        );
    }
    if !residue.is_empty() {
        anyhow::bail!(
            "{} copies of withdrawn words remain outside the event log",
            residue.len()
        );
    }
    println!("no residue: every withdrawn message is gone from derived tables");
    Ok(())
}

#[cfg(all(test, feature = "sqlite-vec"))]
mod sqlite_pool_tests {
    use super::*;

    #[tokio::test]
    async fn every_cli_sqlite_pool_connection_has_sqlite_vec_loaded() {
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}?mode=rwc", dir.path().join("cli.db").display());
        let pool = connect_sqlite(&url, 2).await.unwrap();
        let mut a = pool.acquire().await.unwrap();
        let mut b = pool.acquire().await.unwrap();
        for conn in [&mut a, &mut b] {
            let v: String = sqlx::query_scalar("SELECT vec_version()")
                .fetch_one(&mut **conn)
                .await
                .unwrap();
            assert!(!v.is_empty());
        }
    }
}

#[cfg(test)]
mod init_input_tests {
    use super::reject_blank_identity;

    #[test]
    fn a_blank_workspace_name_or_admin_handle_is_refused() {
        assert!(reject_blank_identity("  ", "admin").is_err());
        assert!(reject_blank_identity("maidan", " \t").is_err());
        assert!(reject_blank_identity("", "").is_err());
        assert!(reject_blank_identity("maidan", "admin").is_ok());
    }
}
