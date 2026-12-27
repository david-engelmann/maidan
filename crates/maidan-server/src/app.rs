use axum::{extract::DefaultBodyLimit, middleware, Router};

/// Default request body-size cap: 2 MiB. Matches axum's implicit extractor
/// default, but now explicit + tunable via `MAIDAN_MAX_BODY_BYTES` — a
/// deployment can tighten it (smaller JSON payloads) or widen it (larger
/// single-shot artifacts) without a rebuild.
const DEFAULT_MAX_BODY_BYTES: usize = 2 * 1024 * 1024;

fn parse_max_body_bytes(raw: Option<String>) -> usize {
    raw.and_then(|s| s.trim().parse::<usize>().ok())
        .filter(|&n| n > 0)
        .unwrap_or(DEFAULT_MAX_BODY_BYTES)
}

/// Resolve the request body-size cap from `MAIDAN_MAX_BODY_BYTES`.
pub fn max_body_bytes_from_env() -> usize {
    parse_max_body_bytes(std::env::var("MAIDAN_MAX_BODY_BYTES").ok())
}

/// Default cap on an artifact upload body (`POST /artifacts` and a multipart
/// part): 100 MiB. Media needs far more than a JSON body does, but a
/// single-shot upload is buffered in memory before it is hashed, so the
/// default stays well under what one replica can hold several of at once. A
/// deployment that takes long recordings raises it.
const DEFAULT_ARTIFACT_MAX_BODY_BYTES: usize = 100 * 1024 * 1024;

fn parse_artifact_max_body_bytes(raw: Option<String>) -> usize {
    raw.and_then(|s| s.trim().parse::<usize>().ok())
        .filter(|&n| n > 0)
        .unwrap_or(DEFAULT_ARTIFACT_MAX_BODY_BYTES)
}

/// Resolve the artifact upload cap from `MAIDAN_ARTIFACT_MAX_BODY_BYTES`, so
/// raising it for media leaves every other route at `MAIDAN_MAX_BODY_BYTES`.
pub fn artifact_max_body_bytes_from_env() -> usize {
    parse_artifact_max_body_bytes(std::env::var("MAIDAN_ARTIFACT_MAX_BODY_BYTES").ok())
}

#[cfg(feature = "bootstrap")]
use crate::bootstrap;
use crate::{
    a2a_agent, agui_stream, app_oauth, apps, auth, automation_deliveries, consistency,
    delivery_ops, dm, federation, fsm_hooks, github, group_dm, health, load_shed, mcp,
    mcp_notifications, mcp_stream, mcp_streamable, metrics, oauth, oidc, openapi, panic_guard,
    quota, rate_limit, reindex_ops, request_id, room_lsn, routes,
    routing::{delete, get, patch, post, put, ProblemFallbacks},
    scim, scim_groups, server_card, session, share_consumer, slack, slack_answers, slash_commands,
    state::AppState,
    trace_context, trace_redaction, webhooks, ws,
};

/// Content-Security-Policy for the server-rendered OAuth pages
/// (`/ui/oauth/consent`, `/ui/oauth/grants`). No inline script, and
/// `style-src` does not allow `'unsafe-inline'`.
///
/// `img-src` allows `data:` (the favicon) and `blob:` (raster attachment
/// previews). `connect-src` is `'self'`, `https:` and `wss:`. The API base
/// defaults to this page's origin, and `'self'` already covers that origin's
/// `http` and `ws`; another host is reached over TLS. Sign-out posts to that
/// same default origin, which is what `form-action 'self'` allows.
pub const OAUTH_PAGE_CSP: &str = "default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' data: blob:; connect-src 'self' https: wss:; font-src 'self'; object-src 'none'; base-uri 'self'; form-action 'self'; frame-ancestors 'none'";

/// Content-Security-Policy for the public waitlist page at `/`. Stricter than
/// the board's: the page loads one stylesheet and one module from this
/// origin, posts JSON to `/waitlist` on this origin, and nothing else. No
/// inline script or style, no images beyond the inline SVG mark, no frames.
/// Style *elements* stay on `'self'`. Style *attributes* are `'unsafe-inline'`
/// because the landing app's motion runtime sets transform and opacity on
/// elements. Scripts stay external: there is no `unsafe-inline` in `script-src`.
pub const LANDING_CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; style-src-attr 'unsafe-inline'; img-src 'self' data:; connect-src 'self'; font-src 'self'; manifest-src 'self'; object-src 'none'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'";

/// [`LANDING_CSP`] on an instance that runs Turnstile, widened the same
/// narrow way as [`CONSOLE_CSP_TURNSTILE`].
pub const LANDING_CSP_TURNSTILE: &str = "default-src 'none'; script-src 'self' https://challenges.cloudflare.com; frame-src https://challenges.cloudflare.com; style-src 'self'; style-src-attr 'unsafe-inline'; img-src 'self' data:; connect-src 'self'; font-src 'self'; manifest-src 'self'; object-src 'none'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'";

/// Content-Security-Policy for the React console at `/ui`. The OAuth pages'
/// policy, plus `style-src-attr 'unsafe-inline'` because the console's motion
/// runtime sets transform and opacity on elements (as the landing's does),
/// and `manifest-src 'self'` for the install manifest. Style *elements* and
/// scripts stay on `'self'`; the build fails on an inline one
/// (web/console/scripts/check-csp.mjs).
pub const CONSOLE_CSP: &str = "default-src 'self'; script-src 'self'; style-src 'self'; style-src-attr 'unsafe-inline'; img-src 'self' data: blob:; connect-src 'self' https: wss:; font-src 'self'; manifest-src 'self'; worker-src 'self'; object-src 'none'; base-uri 'self'; form-action 'self'; frame-ancestors 'none'";

/// [`CONSOLE_CSP`] on an instance that runs Turnstile: the widget's script
/// and its frame may load from Cloudflare's challenge origin, and nothing
/// else changes.
pub const CONSOLE_CSP_TURNSTILE: &str = "default-src 'self'; script-src 'self' https://challenges.cloudflare.com; frame-src https://challenges.cloudflare.com; style-src 'self'; style-src-attr 'unsafe-inline'; img-src 'self' data: blob:; connect-src 'self' https: wss:; font-src 'self'; manifest-src 'self'; worker-src 'self'; object-src 'none'; base-uri 'self'; form-action 'self'; frame-ancestors 'none'";

/// The console's CSP for this instance: Cloudflare's challenge origin appears
/// only when Turnstile is on, and the sign-in provider's only when OIDC is.
pub fn console_csp(state: &AppState) -> String {
    with_signup_form_action(
        state,
        if state.turnstile.is_some() {
            CONSOLE_CSP_TURNSTILE
        } else {
            CONSOLE_CSP
        },
    )
}

/// The waitlist page's CSP for this instance, as [`console_csp`] chooses.
pub fn landing_csp(state: &AppState) -> String {
    with_signup_form_action(
        state,
        if state.turnstile.is_some() {
            LANDING_CSP_TURNSTILE
        } else {
            LANDING_CSP
        },
    )
}

/// `policy` with the sign-in provider's origin added to `form-action`. The
/// console's "Create your workspace" form posts to `/auth/oidc/signup`,
/// which answers 303 to the provider. With `form-action 'self'` alone the
/// browser blocked that hop: the click did nothing, and a second click spent
/// a Turnstile token that was already used. The consent page widens its
/// policy the same way for the client's redirect.
fn with_signup_form_action(state: &AppState, policy: &'static str) -> String {
    widen_form_action(
        policy,
        state
            .oidc
            .as_ref()
            .and_then(|oidc| oidc.authorize_origin())
            .as_deref(),
    )
}

fn widen_form_action(policy: &str, origin: Option<&str>) -> String {
    match origin {
        Some(origin) => policy.replacen(
            "form-action 'self'",
            &format!("form-action 'self' {origin}"),
            1,
        ),
        None => policy.to_string(),
    }
}

/// The headers every waitlist page answer carries, besides its CSP: the page
/// is never framed, never sniffed, and leaks no referrer to the links on it.
fn landing_headers(
    content_type: &'static str,
    csp: String,
) -> [(axum::http::HeaderName, String); 5] {
    use axum::http::header;
    [
        (header::CONTENT_TYPE, content_type.to_string()),
        (header::CONTENT_SECURITY_POLICY, csp),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_string()),
        (header::X_FRAME_OPTIONS, "DENY".to_string()),
        (header::REFERRER_POLICY, "no-referrer".to_string()),
    ]
}

/// What `/` lists when sign-up is off: key, path, label.
pub const ROUTE_INDEX: &[(&str, &str, &str)] = &[
    ("openapi", "/openapi.json", "REST API description (OpenAPI)"),
    ("mcp", "/mcp", "MCP endpoint"),
    ("mcp_worker", "/mcp/worker", "MCP worker profile"),
    ("mcp_reviewer", "/mcp/reviewer", "MCP reviewer profile"),
    ("health", "/health", "health check"),
    ("docs", "/llms.txt", "docs for agents"),
    ("console", "/ui", "console"),
];

/// The route index page loads nothing, so its CSP allows nothing.
pub const ROUTE_INDEX_CSP: &str =
    "default-src 'none'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

/// Every load of the board page or an asset revalidates: `no-cache` lets the
/// browser keep a copy, and the ETag below turns an unchanged one into a 304
/// with no body. A max-age would let a browser run cached modules from before a
/// deploy beside new ones, and the board's ES modules import each other, so a
/// mixed set can break the page.
const UI_CACHE_CONTROL: &str = "no-cache";

/// A strong ETag over a static body's bytes, spelled the way the agent
/// card spells its own: the first 16 bytes of the SHA-256, hex, quoted.
fn strong_etag(body: &[u8]) -> String {
    use sha2::Digest as _;
    format!("\"{}\"", hex::encode(&sha2::Sha256::digest(body)[..16]))
}

/// Whether an `If-None-Match` header names this ETag (the card's matching
/// rules: a comma list, weak prefixes tolerated, `*` matches anything).
fn if_none_match_fresh(headers: &axum::http::HeaderMap, etag: &str) -> bool {
    headers
        .get(axum::http::header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| {
            v.split(',')
                .map(|t| t.trim().trim_start_matches("W/"))
                .any(|t| t == "*" || t == etag)
        })
}

/// The cache headers a board page or asset answer carries, fresh or 304.
fn ui_cache_headers(etag: &str) -> [(axum::http::HeaderName, String); 2] {
    [
        (
            axum::http::header::CACHE_CONTROL,
            UI_CACHE_CONTROL.to_string(),
        ),
        (axum::http::header::ETAG, etag.to_string()),
    ]
}

/// Build the axum [`Router`] with all routes wired up.
///
/// Tested in `tests/health_e2e.rs` by binding the router to a TCP port
/// and curling it; the binary's `main.rs` uses the same router.
pub fn router(state: AppState) -> Router {
    // Routes that answer with a credential (a token, a signing secret, a share
    // ticket) are never stored by a cache and never compressed: compression
    // skips `no-store`, so a secret's length cannot be probed beside text the
    // caller chose (BREACH).
    let no_store = |route: axum::routing::MethodRouter<AppState>| {
        route.layer(middleware::map_response(
            |mut response: axum::response::Response| async move {
                response.headers_mut().insert(
                    axum::http::header::CACHE_CONTROL,
                    axum::http::HeaderValue::from_static("no-store"),
                );
                response
            },
        ))
    };
    // One budget for every route that buffers an artifact upload, so the
    // bytes they hold together stay bounded.
    let artifact_limit = artifact_max_body_bytes_from_env();
    let upload_budget = crate::upload_budget::UploadBudget::from_env(artifact_limit);
    let upload_layers = |route: axum::routing::MethodRouter<AppState>| {
        route
            .layer(DefaultBodyLimit::max(artifact_limit))
            .layer(middleware::from_fn_with_state(
                upload_budget.clone(),
                crate::upload_budget::middleware,
            ))
    };
    // `approval_decide` derives its confirmation links with the same secret
    // the gate's `requestState` is signed with. Without one, its confirmation
    // path refuses, as the answer route does.
    if let Some(secret) = state.subscribe_resume_secret() {
        state
            .mcp
            .set_approval_confirmations(maidan_mcp::ApprovalConfirmationKeys::new(
                secret,
                state.console_origin.clone(),
            ));
    }
    #[cfg(feature = "bootstrap")]
    let bootstrap = Router::new()
        .route("/workspaces", post(routes::create_workspace))
        .route("/workspaces/{wid}/members", post(routes::create_member))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            bootstrap::middleware,
        ));

    let ws_only = Router::new().route("/ws/subscribe", get(ws::subscribe));

    let protected = Router::new()
        .route("/mcp", post(mcp::handler))
        .route("/mcp/worker", post(mcp::worker))
        .route("/mcp/reviewer", post(mcp::reviewer))
        .route("/mcp/coordinator", post(mcp::coordinator))
        .route("/mcp/streamable", post(mcp_streamable::streamable))
        .route("/mcp/streamable", get(mcp_streamable::stream_get))
        .route("/mcp/streamable", delete(mcp_streamable::close_session))
        // A2A v1.0: the JSON-RPC binding (§9), with and without the trailing
        // slash clients append to the advertised URL, and the HTTP+JSON
        // binding (§11).
        .route("/a2a/v1/rpc", post(a2a_agent::json_rpc))
        .route("/a2a/v1/rpc/", post(a2a_agent::json_rpc))
        // `message:send` and `message:stream`: the router captures the
        // `:method` suffix after the static `message` prefix.
        .route("/a2a/v1/message{method}", post(a2a_agent::rest_message))
        .route("/a2a/v1/tasks", get(a2a_agent::rest_list_tasks))
        .route(
            "/a2a/v1/tasks/{id}",
            get(a2a_agent::rest_task_get).merge(post(a2a_agent::rest_task_post)),
        )
        .route(
            "/a2a/v1/tasks/{id}/pushNotificationConfigs",
            post(a2a_agent::rest_create_push_config).merge(get(a2a_agent::rest_list_push_configs)),
        )
        .route(
            "/a2a/v1/tasks/{id}/pushNotificationConfigs/{config_id}",
            get(a2a_agent::rest_get_push_config).merge(delete(a2a_agent::rest_delete_push_config)),
        )
        .route(
            "/a2a/v1/extendedAgentCard",
            get(a2a_agent::rest_extended_agent_card),
        )
        .route("/mcp/notifications", get(mcp_notifications::stream))
        .route("/mcp/stream", get(mcp_stream::stream))
        .route("/agui/stream", get(agui_stream::stream))
        .route("/workspaces/{id}", get(routes::get_workspace))
        .route("/workspaces/{id}", patch(routes::rename_workspace))
        .route("/workspaces/{id}/purge", post(routes::purge_workspace))
        .route(
            "/workspaces/{id}/linear-claim-comments",
            get(routes::get_linear_claim_comments).merge(put(routes::set_linear_claim_comments)),
        )
        .route(
            "/workspaces/{id}/default-engine",
            get(routes::get_workspace_default_engine)
                .merge(put(routes::set_workspace_default_engine)),
        )
        .route(
            "/workspaces/{id}/review-children",
            get(routes::get_workspace_review_children)
                .merge(put(routes::set_workspace_review_children)),
        )
        .route(
            "/workspaces/{id}/run-records",
            get(routes::get_workspace_run_records).merge(put(routes::set_workspace_run_records)),
        )
        .route(
            "/workspaces/{id}/unique-thread-attributes",
            get(routes::get_workspace_unique_thread_attributes)
                .merge(put(routes::set_workspace_unique_thread_attributes)),
        )
        .route("/workspaces/{id}", delete(routes::erase_workspace))
        .route("/workspaces/{id}/audit", get(routes::list_workspace_audit))
        .route("/workspaces/{id}/export", get(routes::export_workspace))
        .route(
            "/workspaces/export/verify",
            post(routes::verify_workspace_export),
        )
        .route("/workspaces/import", post(routes::import_workspace))
        .route("/workspaces/{id}/usage", get(routes::get_workspace_usage))
        .route(
            "/workspaces/{id}/usage-rollup",
            get(routes::get_workspace_usage_rollup),
        )
        .route(
            "/workspaces/{id}/usage-conformance",
            get(routes::get_workspace_usage_conformance),
        )
        .route(
            "/workspaces/{id}/usage-routing",
            get(routes::get_workspace_usage_routing),
        )
        .route(
            "/workspaces/{id}/usage-seats",
            get(routes::get_workspace_usage_seats),
        )
        .route(
            "/workspaces/{id}/usage-rework",
            get(routes::get_workspace_usage_rework),
        )
        .route(
            "/workspaces/{id}/tombstones",
            get(routes::list_workspace_tombstones),
        )
        .route(
            "/workspaces/{id}/kind-census",
            get(routes::get_workspace_kind_census),
        )
        .route(
            "/workspaces/{id}/results",
            get(routes::list_workspace_results),
        )
        .route("/workspaces/{id}/claims", get(routes::list_active_claims))
        .route(
            "/workspaces/{id}/claims/release-own",
            post(routes::release_own_claims),
        )
        .route(
            "/workspaces/{id}/threads",
            get(routes::list_workspace_threads),
        )
        .route(
            "/workspaces/{id}/deferred",
            get(routes::list_deferred_threads),
        )
        .route("/workspaces/{id}/thread-lookup", get(routes::find_thread))
        .route(
            "/workspaces/{id}/usage-meters",
            get(routes::get_workspace_usage_meters),
        )
        .route(
            "/workspaces/{id}/credits",
            get(routes::get_workspace_credits),
        )
        .route(
            "/workspaces/{id}/credits/top-ups",
            post(routes::create_credit_top_up),
        )
        .route(
            "/workspaces/{id}/swarm-metrics",
            get(routes::get_swarm_metrics),
        )
        .route("/workspaces/{id}/pull-watches", post(routes::watch_pull))
        .route(
            "/workspaces/{id}/repo-pauses",
            get(routes::list_repo_pauses)
                .merge(put(routes::pause_repo))
                .merge(delete(routes::resume_repo)),
        )
        .route(
            "/workspaces/{id}/slots",
            get(routes::list_slots)
                .merge(put(routes::set_slot_capacity))
                .merge(delete(routes::clear_slot_capacity)),
        )
        .route(
            "/workspaces/{id}/run-threads",
            get(routes::list_run_threads),
        )
        .route(
            "/workspaces/{id}/run-occupancy",
            get(routes::get_run_occupancy),
        )
        .route(
            "/workspaces/{id}/legal-holds",
            post(routes::place_legal_hold).merge(get(routes::list_workspace_legal_holds)),
        )
        .route(
            "/workspaces/{id}/legal-holds/preserved",
            get(routes::get_preserved_messages),
        )
        .route(
            "/workspaces/{id}/legal-holds/{hold_id}",
            delete(routes::lift_legal_hold),
        )
        // SCIM 2.0 provisioning — outside OpenAPI/capability-map (like /mcp);
        // each handler enforces token:admin inline and scopes to the token's
        // workspace.
        .route(
            "/scim/v2/ServiceProviderConfig",
            get(scim::service_provider_config),
        )
        .route(
            "/scim/v2/Users",
            post(scim::create_user).merge(get(scim::list_users)),
        )
        .route(
            "/scim/v2/Users/{id}",
            get(scim::get_user)
                .merge(put(scim::replace_user))
                .merge(patch(scim::patch_user))
                .merge(delete(scim::delete_user)),
        )
        .route(
            "/scim/v2/Groups",
            post(scim_groups::create_group).merge(get(scim_groups::list_groups)),
        )
        .route(
            "/scim/v2/Groups/{id}",
            get(scim_groups::get_group)
                .merge(put(scim_groups::replace_group))
                .merge(patch(scim_groups::patch_group))
                .merge(delete(scim_groups::delete_group)),
        )
        .route(
            "/workspaces/{id}/wip-limit",
            put(routes::set_wip_limit).merge(get(routes::get_wip_limit)),
        )
        .route(
            "/workspaces/{id}/approval-policy",
            put(routes::set_approval_policy).merge(get(routes::get_approval_policy)),
        )
        .route(
            "/workspaces/{id}/delegation-policy",
            put(routes::set_delegation_policy).merge(get(routes::get_delegation_policy)),
        )
        .route(
            "/workspaces/{id}/retention",
            put(routes::set_retention_policy).merge(get(routes::get_retention_policy)),
        )
        .route(
            "/workspaces/{id}/spawn-budget",
            put(routes::set_spawn_budget).merge(get(routes::get_spawn_budget)),
        )
        .route("/me", get(routes::get_me))
        .route("/tools", get(server_card::tool_catalog))
        .route(
            "/workspaces/{wid}/glossary",
            get(routes::list_glossary_terms),
        )
        .route(
            "/workspaces/{wid}/glossary/{term}",
            put(routes::set_glossary_term)
                .merge(get(routes::get_glossary_term))
                .merge(delete(routes::delete_glossary_term)),
        )
        .route(
            "/workspaces/{wid}/intake",
            post(routes::create_intake_item).merge(get(routes::list_intake_items)),
        )
        .route(
            "/workspaces/{wid}/intake/{id}",
            get(routes::get_intake_item),
        )
        .route(
            "/workspaces/{wid}/intake/{id}/triage",
            post(routes::triage_intake_item),
        )
        .route("/workspaces/{wid}/events", get(routes::list_events))
        .route(
            "/workspaces/{wid}/events/verify",
            get(routes::verify_event_chain),
        )
        .route(
            "/workspaces/{wid}/events/catch-up",
            get(routes::catch_up_events),
        )
        .route("/workspaces/{wid}/snapshot", get(routes::get_log_snapshot))
        .route(
            "/workspaces/{wid}/outbox/{oid}/replay",
            post(routes::replay_quarantined_outbox),
        )
        .route(
            "/workspaces/{wid}/outbox/quarantined",
            get(routes::list_quarantined_outbox),
        )
        .route(
            "/workspaces/{wid}/context",
            get(routes::get_workspace_context),
        )
        .route("/workspaces/{wid}/search", get(routes::search_messages))
        .route("/workspaces/{wid}/members", get(routes::list_members))
        .route(
            "/workspaces/{wid}/agents",
            no_store(post(routes::create_agent)),
        )
        .route(
            "/workspaces/{wid}/members/{mid}/tokens",
            no_store(post(routes::mint_api_token).merge(get(routes::list_api_tokens))),
        )
        .route(
            "/workspaces/{wid}/delegation-grants",
            post(routes::create_delegation_grant).merge(get(routes::list_delegation_grants)),
        )
        .route(
            "/workspaces/{wid}/delegation-grants/{gid}",
            delete(routes::revoke_delegation_grant),
        )
        .route(
            "/workspaces/{wid}/oauth-grants",
            get(routes::list_oauth_grants),
        )
        .route(
            "/workspaces/{wid}/oauth-grants/{gid}/revoke",
            post(routes::revoke_oauth_grant),
        )
        .route(
            "/workspaces/{wid}/apps",
            post(apps::register_app).merge(get(apps::list_apps)),
        )
        .route(
            "/workspaces/{wid}/apps/{app_id}/install",
            post(apps::install_app),
        )
        .route(
            "/workspaces/{wid}/apps/{app_id}/oauth/authorize",
            post(app_oauth::authorize_app_install),
        )
        // OAuth 2.1 authorization endpoint: the member's browser lands here
        // to consent. Behind the bearer middleware, so `auth` is the
        // consenting member whose capabilities bound the grant.
        .route("/oauth/authorize", get(oauth::authorize::authorize))
        .route(
            "/workspaces/{wid}/app-installations",
            get(apps::list_app_installations),
        )
        .route(
            "/workspaces/{wid}/app-installations/{iid}",
            delete(apps::revoke_app_installation),
        )
        .route(
            "/workspaces/{wid}/app-installations/{iid}/tokens",
            no_store(post(apps::mint_app_token)),
        )
        .route(
            "/members/{id}",
            get(routes::get_member).merge(patch(routes::set_member_display_name)),
        )
        .route(
            "/members/{id}/assigned-threads",
            get(routes::list_assigned_threads),
        )
        .route("/members/{id}/wip", get(routes::get_member_wip))
        .route("/members/{id}/occupancy", get(routes::get_member_occupancy))
        .route(
            "/members/{id}/usage-rollup",
            get(routes::get_member_usage_rollup),
        )
        .route(
            "/members/{id}/mentions",
            get(routes::list_mentions_for_member),
        )
        .route("/members/{id}/inbox", get(routes::get_member_inbox))
        .route(
            "/members/{id}/inbox/read",
            post(routes::mark_member_inbox_read),
        )
        .route(
            "/members/{id}/notifications",
            get(routes::list_member_notifications),
        )
        .route(
            "/members/{id}/notifications/grouped",
            get(routes::list_member_notifications_grouped),
        )
        .route(
            "/members/{id}/decisions",
            get(routes::list_member_decisions),
        )
        .route(
            "/members/{id}/manager-digest",
            get(routes::get_member_manager_digest),
        )
        .route("/members/{id}/waiting", get(routes::get_member_waiting))
        .route(
            "/members/{id}/notifications/unread-count",
            get(routes::member_unread_notification_count),
        )
        .route(
            "/members/{id}/notifications/read-all",
            post(routes::mark_all_member_notifications_read),
        )
        .route(
            "/members/{id}/notifications/{nid}/read",
            post(routes::mark_member_notification_read),
        )
        .route(
            "/members/{id}/notifications/{nid}/snooze",
            post(routes::snooze_member_notification),
        )
        .route(
            "/members/{id}/slack-account",
            put(slack_answers::link_slack_account)
                .merge(get(slack_answers::get_slack_account))
                .merge(delete(slack_answers::unlink_slack_account)),
        )
        .route(
            "/members/{id}/notification-prefs",
            put(routes::set_member_notification_pref)
                .merge(get(routes::list_member_notification_prefs)),
        )
        .route(
            "/members/{id}/channel-follows",
            post(routes::follow_member_channel).merge(get(routes::list_member_channel_follows)),
        )
        .route(
            "/members/{id}/channel-follows/{cid}",
            delete(routes::unfollow_member_channel),
        )
        .route(
            "/members/{id}/thread-follows",
            post(routes::follow_member_thread).merge(get(routes::list_member_thread_follows)),
        )
        .route(
            "/members/{id}/thread-follows/{tid}",
            delete(routes::unfollow_member_thread),
        )
        .route(
            "/members/{id}/member-follows",
            post(routes::follow_member_occupancy).merge(get(routes::list_member_occupancy_follows)),
        )
        .route(
            "/members/{id}/member-follows/{followed_id}",
            delete(routes::unfollow_member_occupancy),
        )
        .route(
            "/members/{id}/email",
            put(routes::set_member_email)
                .merge(get(routes::get_member_email))
                .merge(delete(routes::delete_member_email)),
        )
        .route(
            "/members/{id}/delivery-mode",
            put(routes::set_member_delivery_mode).merge(get(routes::get_member_delivery_mode)),
        )
        .route(
            "/members/{id}/push-subscriptions",
            post(routes::register_push_subscription).merge(get(routes::list_push_subscriptions)),
        )
        .route(
            "/members/{id}/push-subscriptions/{sub_id}",
            delete(routes::delete_push_subscription),
        )
        .route(
            "/web-push/vapid-public-key",
            get(routes::get_vapid_public_key),
        )
        .route(
            "/members/{id}/skills",
            post(routes::add_member_skill).merge(get(routes::list_member_skills)),
        )
        .route(
            "/members/{id}/skills/{skill}",
            delete(routes::remove_member_skill),
        )
        .route(
            "/threads/{id}/required-skills",
            post(routes::add_thread_required_skill).merge(get(routes::list_thread_required_skills)),
        )
        .route(
            "/threads/{id}/required-skills/{skill}",
            delete(routes::remove_thread_required_skill),
        )
        .route(
            "/threads/{id}/result",
            put(routes::set_thread_result).merge(get(routes::get_thread_result)),
        )
        .route(
            "/threads/{id}/footprint",
            put(routes::set_thread_footprint).merge(get(routes::get_thread_footprint)),
        )
        .route(
            "/threads/{id}/fingerprint",
            get(routes::get_task_fingerprint),
        )
        .route(
            "/threads/{id}/fingerprint/duplicate-of",
            delete(routes::clear_task_duplicate),
        )
        .route(
            "/threads/{id}/attributes",
            put(routes::set_thread_attributes),
        )
        .route("/threads/{id}/pull", put(routes::register_thread_pull))
        .route("/threads/{id}/plan", post(routes::submit_plan))
        .route("/threads/{id}/plan/release", post(routes::release_plan))
        .route("/threads/{id}/plan/amend", post(routes::amend_plan))
        .route(
            "/threads/{id}/deliveries",
            get(routes::list_thread_deliveries),
        )
        .route(
            "/threads/{id}/transitions",
            get(routes::list_thread_transitions),
        )
        .route(
            "/threads/{id}/deliveries/{did}/replay",
            post(routes::replay_thread_delivery),
        )
        .route(
            "/threads/{id}/steer",
            put(routes::set_thread_steer).merge(get(routes::get_thread_steer)),
        )
        .route(
            "/threads/{id}/lineage",
            put(routes::set_thread_lineage)
                .merge(get(routes::get_thread_lineage))
                .merge(delete(routes::clear_thread_lineage)),
        )
        .route("/threads/{id}/children", get(routes::list_child_threads))
        .route(
            "/threads/{id}/mute",
            post(routes::mute_thread).merge(delete(routes::unmute_thread)),
        )
        .route(
            "/workspaces/{wid}/approval-gates",
            get(routes::list_approval_gates).merge(post(routes::request_approval_gate)),
        )
        .route("/approval-gates/{id}", get(routes::get_approval_gate))
        .route(
            "/approval-gates/{id}/answer",
            post(routes::answer_approval_gate),
        )
        .route(
            "/workspaces/{wid}/dm",
            post(dm::open_dm_conversation).merge(get(dm::list_dm_conversations)),
        )
        .route("/dm/{id}", get(dm::get_dm_conversation))
        .route(
            "/dm/{id}/messages",
            post(dm::post_dm_message).merge(get(dm::list_dm_messages)),
        )
        .route(
            "/workspaces/{wid}/group-dms",
            post(group_dm::open_group_dm).merge(get(group_dm::list_group_dms)),
        )
        .route("/group-dms/{id}", get(group_dm::get_group_dm))
        .route(
            "/group-dms/{id}/messages",
            post(group_dm::post_group_dm_message),
        )
        .route(
            "/workspaces/{wid}/channels",
            post(routes::create_channel).merge(get(routes::list_channels)),
        )
        .route("/channels/{id}", get(routes::get_channel))
        .route("/channels/{id}/boot", get(routes::get_channel_boot))
        .route(
            "/channels/{cid}/queue-depth",
            get(routes::get_channel_queue_depth),
        )
        .route(
            "/channels/{cid}/unclaimable",
            get(routes::list_channel_unclaimable),
        )
        .route("/channels/{cid}/blocked", get(routes::list_channel_blocked))
        .route(
            "/channels/{cid}/occupancy",
            get(routes::get_channel_occupancy),
        )
        .route(
            "/channels/{cid}/mute",
            post(routes::mute_channel).merge(delete(routes::unmute_channel)),
        )
        .route("/channels/{cid}/dlq", get(routes::list_channel_dlq))
        .route(
            "/channels/{cid}/members",
            post(routes::add_channel_member).merge(get(routes::list_channel_members)),
        )
        .route(
            "/channels/{cid}/members/{mid}",
            delete(routes::remove_channel_member),
        )
        .route(
            "/channels/{cid}/threads",
            post(routes::create_thread).merge(get(routes::list_threads)),
        )
        .route(
            "/channels/{cid}/recent-threads",
            get(routes::list_recently_active_threads),
        )
        .route(
            "/channels/{cid}/threads/claim-next",
            post(routes::claim_next_thread),
        )
        .route(
            "/workspaces/{wid}/threads/claim-next",
            post(routes::claim_next_workspace_thread),
        )
        .route(
            "/workspaces/{wid}/queue-depth",
            get(routes::get_workspace_queue_depth),
        )
        .route(
            "/workspaces/{wid}/occupancy",
            get(routes::get_workspace_occupancy),
        )
        .route("/threads/{id}/claim/renew", post(routes::renew_claim))
        .route(
            "/threads/{id}/claim/acknowledge",
            post(routes::acknowledge_claim),
        )
        .route(
            "/threads/{id}/claim/checkpoint",
            post(routes::checkpoint_claim),
        )
        .route(
            "/threads/{id}/claim/run-record",
            post(routes::keep_run_record),
        )
        .route("/threads/{id}/runs", get(routes::list_thread_runs))
        .route("/threads/{id}/claim/release", post(routes::release_claim))
        .route(
            "/threads/{id}/close-abandoned",
            post(routes::close_abandoned_thread),
        )
        .route(
            "/threads/{id}",
            get(routes::get_thread).merge(post(routes::transition_thread)),
        )
        .route("/threads/{id}/context", get(routes::get_thread_context))
        .route(
            "/threads/{id}/context/snapshot",
            post(routes::snapshot_thread_context),
        )
        .route(
            "/threads/{id}/tool-transcript",
            get(routes::get_tool_transcript),
        )
        .route(
            "/threads/{id}/assignee",
            put(routes::assign_thread).merge(delete(routes::unassign_thread)),
        )
        .route(
            "/threads/{id}/owner",
            put(routes::set_thread_owner).merge(delete(routes::remove_thread_owner)),
        )
        .route("/threads/{id}/title", put(routes::rename_thread))
        .route(
            "/threads/{id}/budget",
            put(routes::set_thread_budget)
                .merge(patch(routes::patch_thread_budget))
                .merge(get(routes::get_thread_budget)),
        )
        .route("/threads/{id}/usage", post(routes::report_thread_usage))
        .route(
            "/threads/{id}/usage-rollup",
            get(routes::get_thread_usage_rollup),
        )
        .route(
            "/threads/{id}/usage/otel",
            post(routes::report_thread_usage_otel),
        )
        .route("/threads/{id}/assignee/claim", post(routes::claim_thread))
        .route("/threads/{id}/cancel", post(routes::cancel_thread))
        .route(
            "/threads/{id}/unclaimable",
            put(routes::mark_thread_unclaimable).merge(delete(routes::mark_thread_claimable)),
        )
        .route(
            "/threads/{id}/block",
            put(routes::set_thread_block)
                .merge(get(routes::get_thread_block))
                .merge(delete(routes::clear_thread_block)),
        )
        .route(
            "/threads/{id}/question/answer",
            post(routes::answer_thread_question),
        )
        .route(
            "/threads/{id}/status",
            put(routes::declare_thread_status).merge(get(routes::get_thread_status)),
        )
        .route("/threads/{id}/version", get(routes::get_thread_version))
        .route(
            "/threads/{id}/review-packet",
            get(routes::get_review_packet),
        )
        .route("/threads/{id}/evidence", get(routes::get_evidence_timeline))
        .route(
            "/threads/{id}/evidence-records",
            post(routes::add_evidence_record).merge(get(routes::list_evidence_records)),
        )
        .route(
            "/threads/{id}/artifacts",
            get(routes::list_thread_artifacts),
        )
        .route("/threads/{id}/digest", get(routes::get_thread_digest))
        .route(
            "/threads/{id}/artifacts/{sha256}",
            put(routes::link_thread_artifact).merge(delete(routes::unlink_thread_artifact)),
        )
        .route(
            "/threads/{id}/wait",
            put(routes::set_thread_wait)
                .merge(delete(routes::cancel_thread_wait))
                .merge(get(routes::get_thread_wait)),
        )
        .route(
            "/threads/{id}/priority",
            put(routes::set_thread_priority).merge(get(routes::get_thread_priority)),
        )
        .route(
            "/threads/{id}/dependencies",
            post(routes::add_thread_dependency).merge(get(routes::list_thread_dependencies)),
        )
        .route(
            "/threads/{id}/dependencies/{dep_id}",
            delete(routes::remove_thread_dependency),
        )
        .route(
            "/threads/{id}/dependents",
            get(routes::list_thread_dependents),
        )
        .route("/threads/{tid}/votes", get(routes::list_thread_votes))
        .route(
            "/threads/{tid}/messages",
            post(routes::post_message).merge(get(routes::list_messages)),
        )
        .route(
            "/messages/{id}",
            get(routes::get_message)
                .merge(patch(routes::edit_message))
                .merge(delete(routes::tombstone_message)),
        )
        .route("/messages/{id}/edits", get(routes::list_message_edits))
        .route(
            "/messages/{id}/backlinks",
            get(routes::list_message_backlinks),
        )
        .route("/messages/{id}/purge", delete(routes::purge_message))
        .route("/messages/{id}/seed", post(routes::seed_from_message))
        .route("/messages/{id}/mentions", post(routes::create_mention))
        .route(
            "/messages/{id}/votes",
            post(routes::cast_vote)
                .merge(get(routes::list_votes))
                .merge(delete(routes::retract_vote)),
        )
        .route(
            "/messages/{id}/reactions",
            post(routes::add_reaction)
                .merge(get(routes::list_reactions))
                .merge(delete(routes::remove_reaction)),
        )
        .route(
            "/threads/{id}/pins",
            post(routes::pin_message)
                .merge(get(routes::list_pins))
                .merge(delete(routes::unpin_message)),
        )
        // The route layer is inner to the router-wide limit, so it wins here.
        .route("/artifacts", upload_layers(post(routes::upload_artifact)))
        .route(
            "/artifacts/multipart",
            post(routes::begin_multipart_artifact).merge(delete(routes::abort_multipart_artifact)),
        )
        .route(
            "/artifacts/multipart/{upload_id}/complete",
            post(routes::complete_multipart_artifact),
        )
        .route(
            "/artifacts/multipart/{upload_id}/parts/{part_number}",
            upload_layers(put(routes::upload_multipart_artifact_part)),
        )
        .route(
            "/artifacts/{sha}",
            get(routes::get_artifact).merge(delete(routes::erase_artifact)),
        )
        .route("/artifacts/{sha}/meta", get(routes::get_artifact_metadata))
        .route(
            "/references",
            post(routes::create_reference).merge(get(routes::list_references)),
        )
        .route("/tokens/{id}", delete(routes::revoke_api_token))
        .route(
            "/tokens/{id}/rotate",
            no_store(post(routes::rotate_api_token)),
        )
        // On the bearer tree because what it exchanges is the bearer.
        .route(
            "/auth/session/from-token",
            no_store(post(session::session_from_token)),
        )
        .route(
            "/tokens/attenuate",
            no_store(post(routes::attenuate_api_token)),
        )
        .route(
            "/tokens/delegate",
            no_store(post(routes::delegate_api_token)),
        )
        .route(
            "/workspaces/{wid}/share-tickets",
            no_store(post(routes::create_share_ticket).merge(get(routes::list_share_tickets))),
        )
        .route(
            "/workspaces/{wid}/share-tickets/{tid}",
            delete(routes::revoke_share_ticket),
        )
        .route(
            "/workspaces/{wid}/invites",
            no_store(
                post(routes::create_workspace_invite).merge(get(routes::list_workspace_invites)),
            ),
        )
        .route(
            "/workspaces/{wid}/invites/{iid}",
            delete(routes::revoke_workspace_invite),
        )
        .route("/capability-sets", get(routes::list_capability_sets))
        .route("/workspaces/{id}/room", get(routes::get_workspace_room))
        .route(
            "/workspaces/{id}/handle",
            get(routes::get_workspace_handle).merge(put(routes::set_workspace_handle)),
        )
        .route(
            "/workspaces/{wid}/peers",
            no_store(post(federation::create_peer).merge(get(federation::list_peers))),
        )
        .route(
            "/workspaces/{wid}/peers/{pid}",
            delete(federation::delete_peer),
        )
        .route(
            "/workspaces/{wid}/task-schedules",
            post(routes::create_task_schedule).merge(get(routes::list_task_schedules)),
        )
        .route(
            "/task-schedules/{id}",
            put(routes::set_task_schedule_active).merge(delete(routes::delete_task_schedule)),
        )
        .route(
            "/workspaces/{wid}/recipes",
            post(routes::create_recipe).merge(get(routes::list_recipes)),
        )
        .route(
            "/workspaces/{wid}/recipes/{id}",
            get(routes::get_recipe).merge(delete(routes::delete_recipe)),
        )
        .route(
            "/workspaces/{wid}/recipes/{id}/instantiate",
            post(routes::instantiate_recipe),
        )
        .route(
            "/workspaces/{wid}/secrets",
            post(routes::create_secret).merge(get(routes::list_secrets)),
        )
        .route(
            "/workspaces/{wid}/secrets/{name}/resolve",
            post(routes::resolve_secret),
        )
        .route(
            "/workspaces/{wid}/secrets/{name}",
            delete(routes::delete_secret),
        )
        .route(
            "/workspaces/{wid}/secret-egress-hosts",
            post(routes::allow_secret_egress_host).merge(get(routes::list_secret_egress_hosts)),
        )
        .route(
            "/workspaces/{wid}/secret-egress-hosts/{host}",
            delete(routes::revoke_secret_egress_host),
        )
        .route(
            "/members/{id}/freeze",
            post(routes::freeze_member)
                .merge(delete(routes::unfreeze_member))
                .merge(get(routes::get_member_freeze)),
        )
        .route(
            "/workspaces/{wid}/frozen-members",
            get(routes::list_frozen_members),
        )
        .route(
            "/workspaces/{wid}/memory-blocks",
            post(routes::create_memory_block).merge(get(routes::list_memory_blocks)),
        )
        .route(
            "/workspaces/{wid}/memory-blocks/{id}",
            get(routes::get_memory_block)
                .merge(put(routes::set_memory_block_value))
                .merge(delete(routes::delete_memory_block)),
        )
        .route(
            "/threads/{id}/memory-blocks",
            get(routes::list_thread_memory_blocks),
        )
        .route(
            "/threads/{id}/memory-blocks/{block_id}",
            post(routes::attach_memory_block).merge(delete(routes::detach_memory_block)),
        )
        .route(
            "/threads/{id}/review-requirement",
            put(routes::set_review_requirement)
                .merge(get(routes::get_review_requirement))
                .merge(delete(routes::clear_review_requirement)),
        )
        .route(
            "/threads/{id}/reviewers",
            post(routes::add_reviewer).merge(get(routes::list_reviewers)),
        )
        .route(
            "/threads/{id}/reviewers/{member_id}",
            delete(routes::remove_reviewer),
        )
        .route(
            "/threads/{id}/reviews",
            post(routes::submit_review).merge(get(routes::list_reviews)),
        )
        .route(
            "/threads/{id}/reviews/history",
            get(routes::list_review_history),
        )
        .route(
            "/threads/{id}/review-status",
            get(routes::get_review_status),
        )
        .route(
            "/threads/{id}/land-gate",
            put(routes::set_land_gate)
                .merge(get(routes::get_land_gate))
                .merge(delete(routes::clear_land_gate)),
        )
        .route(
            "/threads/{id}/land-gate/history",
            get(routes::list_land_gate_history),
        )
        .route(
            "/threads/{id}/land-gate/requirement",
            put(routes::require_land_gate),
        )
        .route(
            "/threads/{id}/land-gate/advice",
            post(routes::advise_land_gate).merge(get(routes::list_land_gate_advice)),
        )
        .route(
            "/workspaces/{id}/land-gate/advice",
            get(routes::list_workspace_land_gate_advice),
        )
        .route(
            "/workspaces/{id}/land-gate/advisor",
            get(routes::get_land_gate_advisor)
                .merge(put(routes::set_land_gate_advisor))
                .merge(delete(routes::clear_land_gate_advisor)),
        )
        .route(
            "/workspaces/{wid}/webhooks",
            no_store(post(webhooks::create_webhook).merge(get(webhooks::list_webhooks))),
        )
        .route(
            "/workspaces/{wid}/webhooks/{whid}",
            delete(webhooks::revoke_webhook),
        )
        .route(
            "/workspaces/{wid}/mention-webhook",
            get(webhooks::get_mention_webhook).merge(put(webhooks::set_mention_webhook)),
        )
        .route(
            "/workspaces/{wid}/slash-commands",
            no_store(
                post(slash_commands::create_slash_command)
                    .merge(get(slash_commands::list_slash_commands)),
            ),
        )
        .route(
            "/workspaces/{wid}/slash-commands/{cid}",
            delete(slash_commands::revoke_slash_command),
        )
        .route(
            "/workspaces/{wid}/slack-links",
            post(slack::link_slack_channel).merge(get(slack::list_slack_channel_links)),
        )
        .route(
            "/workspaces/{wid}/slack-links/{slack_channel_id}",
            delete(slack::unlink_slack_channel),
        )
        .route(
            "/workspaces/{wid}/github-links",
            post(github::link_github_issue)
                .merge(get(github::list_github_issue_links))
                .merge(delete(github::unlink_github_issue)),
        )
        .route(
            "/workspaces/{wid}/egress-targets",
            post(routes::allow_egress_target).merge(get(routes::list_egress_targets)),
        )
        .route(
            "/workspaces/{wid}/egress-targets/{tid}",
            delete(routes::revoke_egress_target),
        )
        .route(
            "/workspaces/{wid}/connections",
            no_store(get(routes::list_connections)),
        )
        .route(
            "/workspaces/{wid}/connections/{surface}",
            put(routes::set_connection).merge(delete(routes::clear_connection)),
        )
        .route(
            "/workspaces/{wid}/fsm-hooks",
            no_store(post(fsm_hooks::create_fsm_hook).merge(get(fsm_hooks::list_fsm_hooks))),
        )
        .route(
            "/workspaces/{wid}/fsm-hooks/{hid}",
            delete(fsm_hooks::revoke_fsm_hook),
        )
        .route(
            "/workspaces/{wid}/deliveries",
            get(delivery_ops::list_deliveries),
        )
        .route(
            "/workspaces/{wid}/deliveries/{did}",
            get(delivery_ops::get_delivery),
        )
        .route(
            "/workspaces/{wid}/deliveries/{did}/replay",
            post(delivery_ops::replay_delivery),
        )
        // Every result delivery in the workspace at once, so the console's
        // Deliveries tab shows what failed without opening each thread.
        .route(
            "/workspaces/{wid}/result-deliveries",
            get(routes::list_workspace_result_deliveries),
        )
        .route(
            "/operator/reindex-embeddings",
            post(reindex_ops::start_reindex_embeddings),
        )
        .route(
            "/operator/reindex-embeddings/{job_id}",
            get(reindex_ops::get_reindex_embeddings_job),
        )
        .route(
            "/operator/export-public-key",
            get(routes::export_public_key),
        )
        .route("/operator/audit", get(routes::list_global_audit))
        .route("/operator/legal-holds", get(routes::list_legal_holds))
        .route("/operator/waitlist", get(routes::list_waitlist))
        .route("/operator/waitlist/export", get(routes::export_waitlist))
        .route(
            "/operator/waitlist/{id}/invite",
            no_store(post(routes::invite_waitlist_entry)),
        )
        // Three secrets in the answer, so it is never cached.
        .route(
            "/operator/review-accounts",
            no_store(post(crate::review_account::mint_review_account)),
        )
        .route(
            "/operator/workspaces",
            no_store(post(routes::provision_workspace)),
        )
        .route(
            "/operator/workspaces/{id}",
            delete(routes::operator_erase_workspace),
        )
        .route(
            "/operator/workspaces/{id}/suspension",
            get(routes::get_workspace_suspension)
                .merge(put(routes::suspend_workspace))
                .merge(delete(routes::lift_workspace_suspension)),
        )
        .route("/operator/status", get(crate::status::operator_status))
        .route(
            "/operator/usage-meters",
            get(routes::list_operator_usage_meters),
        )
        .route(
            "/operator/credits/unmatched",
            get(routes::list_unmatched_credit_deposits),
        )
        .route(
            "/operator/workspaces/{id}/credits/grants",
            post(routes::grant_workspace_credits),
        )
        .route("/operator/mail/dead", get(routes::list_dead_mail))
        .route(
            "/operator/mail/dead/{id}/requeue",
            post(routes::requeue_dead_mail),
        )
        .route("/operator/egress/dead", get(routes::list_dead_egress))
        .route(
            "/operator/egress/dead/{id}/requeue",
            post(routes::requeue_dead_egress),
        )
        .route("/operator/github/mark-ready", post(routes::mark_pull_ready))
        .route(
            "/operator/github/enqueue",
            post(routes::enqueue_pull)
                .merge(get(routes::enqueue_status))
                .merge(delete(routes::dequeue_pull)),
        )
        .route(
            "/workspaces/{wid}/automation/dlq",
            get(automation_deliveries::list_quarantined_automation_deliveries),
        )
        .route(
            "/workspaces/{wid}/automation/deliveries",
            get(automation_deliveries::list_automation_deliveries),
        )
        .route(
            "/workspaces/{wid}/automation/deliveries/{did}",
            get(automation_deliveries::get_automation_delivery),
        )
        .route(
            "/workspaces/{wid}/automation/deliveries/{did}/replay",
            post(automation_deliveries::replay_automation_delivery),
        )
        .layer(middleware::from_fn_with_state(
            state.clone(),
            quota::middleware,
        ))
        // Inside auth (it needs the caller) and outside quota (a replay is
        // not a new write).
        .layer(middleware::from_fn_with_state(
            state.clone(),
            crate::idempotency::middleware,
        ))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            auth::middleware,
        ))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            consistency::middleware,
        ))
        // Outermost, so it sees the auth layer's 401.
        .layer(middleware::from_fn_with_state(
            state.clone(),
            oauth::challenge,
        ));

    let a2a = Router::new()
        .route("/a2a/v1/events", post(federation::ingest_events))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            federation::peer_auth_middleware,
        ));

    // Cross-organization share tickets have their own credential type and
    // read-only route tree. Never merge these routes into `protected`: doing
    // so would let the ordinary API-token resolver define their authority.
    let share = Router::new()
        .route("/share/manifest", get(share_consumer::manifest))
        .route("/share/threads", get(share_consumer::list_threads))
        .route(
            "/share/threads/{tid}/messages",
            get(share_consumer::list_messages),
        )
        .route(
            "/share/artifacts/{sha}",
            get(share_consumer::download_artifact),
        )
        .layer(middleware::from_fn_with_state(
            state.clone(),
            share_consumer::middleware,
        ));

    // The public waitlist page. It is part of sign-up, like the form's POST.
    // An instance without sign-up answers `/` with a route index instead.
    async fn landing_page(
        axum::extract::State(state): axum::extract::State<AppState>,
        headers: axum::http::HeaderMap,
    ) -> axum::response::Response {
        if crate::routes::require_signup(&state).is_err() {
            return route_index(&headers);
        }
        let signup_open = state
            .oidc
            .as_ref()
            .is_some_and(|runtime| runtime.settings.signup && runtime.settings.signup_open);
        let page = include_str!("../static/landing/dist/index.html")
            .replace(
                "<!-- policy-links -->",
                &crate::routes::policy_links_html(&state),
            )
            // Read before the first paint, so the page never shows "Join the
            // waitlist" and then swaps it once discovery answers.
            .replace(
                r#"<meta name="maidan-signup" content="closed" />"#,
                if signup_open {
                    r#"<meta name="maidan-signup" content="open" />"#
                } else {
                    r#"<meta name="maidan-signup" content="closed" />"#
                },
            );
        landing_body(
            &headers,
            landing_csp(&state),
            "text/html; charset=utf-8",
            page.as_bytes(),
        )
    }

    /// `/` without sign-up: where to go next. JSON unless the client asks for
    /// HTML and not JSON; the HTML has no script or style, under a CSP that
    /// allows neither.
    fn route_index(headers: &axum::http::HeaderMap) -> axum::response::Response {
        use axum::http::header;
        use axum::response::IntoResponse as _;
        let accept = headers
            .get(header::ACCEPT)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase();
        let html = accept.contains("text/html") && !accept.contains("application/json");
        if !html {
            let routes: serde_json::Map<String, serde_json::Value> = ROUTE_INDEX
                .iter()
                .map(|(key, path, _)| ((*key).to_string(), serde_json::json!(path)))
                .collect();
            return (
                [(header::CACHE_CONTROL, "no-cache")],
                axum::Json(serde_json::json!({ "name": "maidan", "routes": routes })),
            )
                .into_response();
        }
        let items: String = ROUTE_INDEX
            .iter()
            .map(|(_, path, label)| format!("<li><a href=\"{path}\">{path}</a> {label}</li>"))
            .collect();
        let page = format!(
            "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
             <title>maidan</title></head><body><h1>maidan</h1><ul>{items}</ul></body></html>"
        );
        (
            landing_headers("text/html; charset=utf-8", ROUTE_INDEX_CSP.to_string()),
            [(header::CACHE_CONTROL, "no-cache")],
            page,
        )
            .into_response()
    }

    async fn landing_asset(
        crate::extract::ApiPath(name): crate::extract::ApiPath<String>,
        axum::extract::State(state): axum::extract::State<AppState>,
        headers: axum::http::HeaderMap,
    ) -> Result<axum::response::Response, axum::http::StatusCode> {
        if crate::routes::require_signup(&state).is_err() {
            return Err(axum::http::StatusCode::NOT_FOUND);
        }
        // Names are pinned by the Vite build (see web/landing/vite.config.ts).
        let (content_type, body): (&str, &[u8]) = match name.as_str() {
            "app.js" => (
                "text/javascript; charset=utf-8",
                include_bytes!("../static/landing/dist/app.js"),
            ),
            "vendor.js" => (
                "text/javascript; charset=utf-8",
                include_bytes!("../static/landing/dist/vendor.js"),
            ),
            // The helpers app.js and vendor.js share, split out by Rolldown.
            "rolldown-runtime.js" => (
                "text/javascript; charset=utf-8",
                include_bytes!("../static/landing/dist/rolldown-runtime.js"),
            ),
            // The invite sheet and motion, loaded only when the sheet opens on
            // an instance that signs people up by invite.
            "join.js" => (
                "text/javascript; charset=utf-8",
                include_bytes!("../static/landing/dist/join.js"),
            ),
            "motion.js" => (
                "text/javascript; charset=utf-8",
                include_bytes!("../static/landing/dist/motion.js"),
            ),
            // The room's board, loaded when its section nears the screen.
            "room.js" => (
                "text/javascript; charset=utf-8",
                include_bytes!("../static/landing/dist/room.js"),
            ),
            // The journey behind the whole page (raw WebGL2): liquid light,
            // hot in the hero and at rest behind the sections. Loaded once
            // the hero's words have painted.
            "journey.js" => (
                "text/javascript; charset=utf-8",
                include_bytes!("../static/landing/dist/journey.js"),
            ),
            "style.css" => (
                "text/css; charset=utf-8",
                include_bytes!("../static/landing/dist/style.css"),
            ),
            "geist.woff2" => (
                "font/woff2",
                include_bytes!("../static/landing/dist/geist.woff2"),
            ),
            "og.png" => ("image/png", include_bytes!("../static/landing/dist/og.png")),
            "icon.png" => (
                "image/png",
                include_bytes!("../static/landing/dist/icon.png"),
            ),
            // The console and three agents' terminals in one recording
            // (scripts/make-swarm-clip.sh), and its still for reduced motion.
            "swarm.gif" => (
                "image/gif",
                include_bytes!("../static/landing/dist/swarm.gif"),
            ),
            "swarm.png" => (
                "image/png",
                include_bytes!("../static/landing/dist/swarm.png"),
            ),
            // The same two as AVIF, which a browser that reads it takes
            // instead: the clip at a fifth of the GIF's bytes.
            "swarm.avif" => (
                "image/avif",
                include_bytes!("../static/landing/dist/swarm.avif"),
            ),
            "swarm-still.avif" => (
                "image/avif",
                include_bytes!("../static/landing/dist/swarm-still.avif"),
            ),
            // The same four recorded in the console's light theme, for the
            // light page.
            "swarm-light.gif" => (
                "image/gif",
                include_bytes!("../static/landing/dist/swarm-light.gif"),
            ),
            "swarm-light.png" => (
                "image/png",
                include_bytes!("../static/landing/dist/swarm-light.png"),
            ),
            "swarm-light.avif" => (
                "image/avif",
                include_bytes!("../static/landing/dist/swarm-light.avif"),
            ),
            "swarm-light-still.avif" => (
                "image/avif",
                include_bytes!("../static/landing/dist/swarm-light-still.avif"),
            ),
            _ => return Err(axum::http::StatusCode::NOT_FOUND),
        };
        Ok(landing_body(
            &headers,
            landing_csp(&state),
            content_type,
            body,
        ))
    }

    // The React console at /ui. Static and public: the API calls it makes
    // carry the auth.
    async fn console_index(
        axum::extract::State(state): axum::extract::State<AppState>,
        headers: axum::http::HeaderMap,
    ) -> axum::response::Response {
        landing_body(
            &headers,
            console_csp(&state),
            "text/html; charset=utf-8",
            include_bytes!("../static/console/dist/index.html"),
        )
    }

    async fn console_asset(
        crate::extract::ApiPath(name): crate::extract::ApiPath<String>,
        axum::extract::State(state): axum::extract::State<AppState>,
        headers: axum::http::HeaderMap,
    ) -> Result<axum::response::Response, axum::http::StatusCode> {
        // Names are pinned by the Vite build (see web/console/vite.config.ts).
        let (content_type, body): (&str, &[u8]) = match name.as_str() {
            "app.js" => (
                "text/javascript; charset=utf-8",
                include_bytes!("../static/console/dist/app.js"),
            ),
            "vendor.js" => (
                "text/javascript; charset=utf-8",
                include_bytes!("../static/console/dist/vendor.js"),
            ),
            // The helpers app.js and vendor.js share, split out by Rolldown.
            "rolldown-runtime.js" => (
                "text/javascript; charset=utf-8",
                include_bytes!("../static/console/dist/rolldown-runtime.js"),
            ),
            // Sets the stored theme on <html> before the first paint
            // (web/console/public/theme.js).
            "theme.js" => (
                "text/javascript; charset=utf-8",
                include_bytes!("../static/console/dist/theme.js"),
            ),
            "style.css" => (
                "text/css; charset=utf-8",
                include_bytes!("../static/console/dist/style.css"),
            ),
            "geist.woff2" => (
                "font/woff2",
                include_bytes!("../static/console/dist/geist.woff2"),
            ),
            "icon.png" => (
                "image/png",
                include_bytes!("../static/console/dist/icon.png"),
            ),
            "icon-192.png" => (
                "image/png",
                include_bytes!("../static/console/dist/icon-192.png"),
            ),
            "icon-512.png" => (
                "image/png",
                include_bytes!("../static/console/dist/icon-512.png"),
            ),
            // Install manifest and service worker (web/console/src/pwa). The
            // worker caches only these static files, never an API answer.
            "manifest.webmanifest" => (
                "application/manifest+json",
                include_bytes!("../static/console/dist/manifest.webmanifest"),
            ),
            "sw.js" => (
                "text/javascript; charset=utf-8",
                include_bytes!("../static/console/dist/sw.js"),
            ),
            _ => return Err(axum::http::StatusCode::NOT_FOUND),
        };
        Ok(landing_body(
            &headers,
            console_csp(&state),
            content_type,
            body,
        ))
    }

    fn landing_body(
        headers: &axum::http::HeaderMap,
        csp: String,
        content_type: &'static str,
        body: &[u8],
    ) -> axum::response::Response {
        use axum::response::IntoResponse as _;
        let etag = strong_etag(body);
        if if_none_match_fresh(headers, &etag) {
            return (
                axum::http::StatusCode::NOT_MODIFIED,
                landing_headers(content_type, csp),
                ui_cache_headers(&etag),
            )
                .into_response();
        }
        (
            landing_headers(content_type, csp),
            ui_cache_headers(&etag),
            body.to_vec(),
        )
            .into_response()
    }

    // The agent-facing index (llmstxt.org): how to connect and the work loop,
    // with paths relative to this server. Public like `/ui`, and static.
    async fn llms_txt() -> impl axum::response::IntoResponse {
        (
            [(
                axum::http::header::CONTENT_TYPE,
                "text/markdown; charset=utf-8",
            )],
            include_str!("../static/llms.txt"),
        )
    }

    let session_auth = middleware::from_fn_with_state(state.clone(), session::require_middleware);

    let auth_routes = Router::new()
        .route("/auth/oidc/login", get(oidc::login))
        // Invited sign-up through the same front door; the handler 404s
        // unless the instance turned sign-up on.
        .route(
            "/auth/oidc/signup",
            get(oidc::signup).merge(post(oidc::signup_form)),
        )
        .route("/auth/oidc/callback", get(oidc::callback))
        // The public waitlist form's POST: signed-out by design, charged
        // per address and per email domain by the rate-limit middleware.
        .route("/waitlist", post(routes::join_waitlist))
        // The demo's per-visitor sandbox: signed-out by design, 404 unless
        // `MAIDAN_DEMO_SANDBOX=1`, charged per address by the rate-limit
        // middleware. Its answer carries three secrets.
        .route("/sandbox", no_store(post(crate::sandbox::mint)))
        .route("/auth/logout", post(oidc::logout))
        .route(
            "/auth/session",
            get(session::get_session).layer(session_auth.clone()),
        )
        // The workspaces this person can switch to. Switching itself is a fresh
        // sign-in at `/auth/oidc/login`; no route mints a session for another
        // workspace from this one.
        .route(
            "/auth/session/workspaces",
            get(session::list_session_workspaces).layer(session_auth.clone()),
        )
        .route(
            "/auth/session/mint",
            no_store(post(session::mint_first_admin_token).layer(session_auth.clone())),
        )
        // A model's confirmation link is spent here, by the signed-in person
        // only: the session cookie, never a bearer. The handler checks the
        // strict origin and the accepting credential itself.
        .route(
            "/auth/approval-confirmations/confirm",
            post(routes::confirm_approval_gate).layer(session_auth.clone()),
        );

    let ui_api_read = Router::new()
        .route("/ui/api/workspaces/{wid}/events", get(routes::list_events))
        .route(
            "/ui/api/workspaces/{wid}/land-gate/advisor",
            get(routes::get_land_gate_advisor),
        )
        .route(
            "/ui/api/workspaces/{wid}/channels",
            get(routes::list_channels),
        )
        .route("/ui/api/channels/{cid}/threads", get(routes::list_threads))
        .route("/ui/api/threads/{tid}/messages", get(routes::list_messages))
        .route("/ui/api/threads/{tid}", get(routes::get_thread))
        // The tool catalog: the same handler and the same `workspace:read`
        // check as `GET /tools`, so a signed-in session sees one list.
        .route("/ui/api/tools", get(server_card::tool_catalog))
        .route(
            "/ui/api/workspaces/{wid}/usage-meters",
            get(routes::get_workspace_usage_meters),
        )
        .route(
            "/ui/api/threads/{tid}/review-status",
            get(routes::get_review_status),
        )
        .route(
            "/ui/api/threads/{tid}/review-packet",
            get(routes::get_review_packet),
        )
        .route(
            "/ui/api/threads/{tid}/evidence",
            get(routes::get_evidence_timeline),
        )
        .route("/ui/api/threads/{tid}/runs", get(routes::list_thread_runs))
        // The approval card's decider after a reload, and who linked each
        // artifact: the bearer tree's reads, behind the same thread check.
        .route("/ui/api/threads/{tid}/reviews", get(routes::list_reviews))
        .route(
            "/ui/api/threads/{tid}/artifacts",
            get(routes::list_thread_artifacts),
        )
        // Who moved the task into review, so the approval card can name them.
        .route(
            "/ui/api/threads/{tid}/transitions",
            get(routes::list_thread_transitions),
        )
        .route("/ui/api/workspaces/{wid}", get(routes::get_workspace))
        .route(
            "/ui/api/workspaces/{wid}/search",
            get(routes::search_messages),
        )
        .route(
            "/ui/api/workspaces/{wid}/audit",
            get(routes::list_workspace_audit),
        )
        .route(
            "/ui/api/workspaces/{wid}/peers",
            get(federation::list_peers),
        )
        .route(
            "/ui/api/messages/{mid}/edits",
            get(routes::list_message_edits),
        )
        .route(
            "/ui/api/messages/{mid}/reactions",
            get(routes::list_reactions),
        )
        .route("/ui/api/messages/{mid}/votes", get(routes::list_votes))
        .route(
            "/ui/api/threads/{tid}/votes",
            get(routes::list_thread_votes),
        )
        .route("/ui/api/threads/{tid}/pins", get(routes::list_pins))
        .route(
            "/ui/api/workspaces/{wid}/group-dms",
            get(group_dm::list_group_dms),
        )
        .route("/ui/api/group-dms/{id}", get(group_dm::get_group_dm))
        .route(
            "/ui/api/workspaces/{wid}/dm",
            get(dm::list_dm_conversations),
        )
        .route(
            "/ui/api/workspaces/{wid}/slash-commands",
            get(slash_commands::list_slash_commands),
        )
        .route(
            "/ui/api/workspaces/{wid}/deliveries",
            get(delivery_ops::list_deliveries),
        )
        .route(
            "/ui/api/workspaces/{wid}/result-deliveries",
            get(routes::list_workspace_result_deliveries),
        )
        .route(
            "/ui/api/workspaces/{wid}/members",
            get(routes::list_members),
        )
        .route(
            "/ui/api/workspaces/{wid}/members/{mid}/tokens",
            get(routes::list_api_tokens),
        )
        .route(
            "/ui/api/workspaces/{wid}/app-installations",
            get(apps::list_app_installations),
        )
        .route("/ui/api/members/{id}", get(routes::get_member))
        .route(
            "/ui/api/members/{id}/notifications",
            get(routes::list_member_notifications),
        )
        .route(
            "/ui/api/members/{id}/notifications/unread-count",
            get(routes::member_unread_notification_count),
        )
        .route(
            "/ui/api/workspaces/{wid}/approval-gates",
            get(routes::list_approval_gates),
        )
        .route("/ui/api/me", get(routes::get_me))
        // Work tab: the human work-observability console — queue depth,
        // occupancy, task results, DAG dependencies, and schedules.
        .route(
            "/ui/api/channels/{cid}/queue-depth",
            get(routes::get_channel_queue_depth),
        )
        .route(
            "/ui/api/channels/{cid}/occupancy",
            get(routes::get_channel_occupancy),
        )
        .route(
            "/ui/api/threads/{tid}/result",
            get(routes::get_thread_result),
        )
        .route(
            "/ui/api/threads/{tid}/dependencies",
            get(routes::list_thread_dependencies),
        )
        .route(
            "/ui/api/workspaces/{wid}/task-schedules",
            get(routes::list_task_schedules),
        )
        // Prefs console: a member's notification preferences, delivery, and
        // follows — self-only reads.
        .route(
            "/ui/api/members/{id}/notification-prefs",
            get(routes::list_member_notification_prefs),
        )
        .route(
            "/ui/api/members/{id}/delivery-mode",
            get(routes::get_member_delivery_mode),
        )
        .route(
            "/ui/api/members/{id}/slack-account",
            get(slack_answers::get_slack_account),
        )
        .route("/ui/api/members/{id}/email", get(routes::get_member_email))
        .route(
            "/ui/api/web-push/vapid-public-key",
            get(routes::get_vapid_public_key),
        )
        .route(
            "/ui/api/members/{id}/channel-follows",
            get(routes::list_member_channel_follows),
        )
        .route(
            "/ui/api/members/{id}/thread-follows",
            get(routes::list_member_thread_follows),
        )
        // Looking-glass explorer: artifact metadata by sha
        // (events/threads/peers reuse the routes above).
        .route(
            "/ui/api/artifacts/{sha}/meta",
            get(routes::get_artifact_metadata),
        )
        // The bytes, so a signed-in viewer's thread can show an image.
        .route("/ui/api/artifacts/{sha}", get(routes::get_artifact))
        // Waiting-on-you inbox.
        .route(
            "/ui/api/members/{id}/waiting",
            get(routes::get_member_waiting),
        )
        .layer(middleware::from_fn_with_state(
            state.clone(),
            auth::session_or_bearer_middleware,
        ));

    let ui_api_write = Router::new()
        .route("/ui/api/workspaces/{wid}", patch(routes::rename_workspace))
        // "Add an agent" in the console: a signed-in admin makes an agent
        // member and its worker token without holding an admin token.
        .route(
            "/ui/api/workspaces/{wid}/agents",
            no_store(post(routes::ui_create_agent)),
        )
        // Invites in the console: the person who opened the workspace
        // invites people without holding an admin token.
        .route(
            "/ui/api/workspaces/{wid}/invites",
            no_store(
                post(routes::ui_create_workspace_invite)
                    .merge(get(routes::ui_list_workspace_invites)),
            ),
        )
        .route(
            "/ui/api/workspaces/{wid}/invites/{iid}",
            delete(routes::ui_revoke_workspace_invite),
        )
        .route(
            "/ui/api/workspaces/{wid}/channels",
            post(routes::create_channel),
        )
        .route(
            "/ui/api/channels/{cid}/threads",
            post(routes::create_thread),
        )
        .route("/ui/api/threads/{tid}/messages", post(routes::post_message))
        .route(
            "/ui/api/threads/{tid}/artifacts/{sha}",
            put(routes::link_thread_artifact).merge(delete(routes::unlink_thread_artifact)),
        )
        .route("/ui/api/threads/{tid}", post(routes::transition_thread))
        // Ending a task early from the task sheet: the bearer handlers, so a
        // session meets the same capability and creator checks a token does.
        .route("/ui/api/threads/{tid}/cancel", post(routes::cancel_thread))
        .route(
            "/ui/api/threads/{tid}/close-abandoned",
            post(routes::close_abandoned_thread),
        )
        .route(
            "/ui/api/threads/{tid}/block",
            delete(routes::clear_thread_block),
        )
        .route("/ui/api/threads/{tid}/reviews", post(routes::submit_review))
        // Advice on the task sheet, and the workspace's own key under Tools:
        // the bearer handlers, which take a signed-in admin for the key.
        .route(
            "/ui/api/threads/{tid}/land-gate/advice",
            post(routes::advise_land_gate),
        )
        .route(
            "/ui/api/workspaces/{wid}/land-gate/advisor",
            put(routes::set_land_gate_advisor).merge(delete(routes::clear_land_gate_advisor)),
        )
        .route("/ui/api/messages/{mid}", patch(routes::edit_message))
        .route(
            "/ui/api/artifacts",
            upload_layers(post(routes::upload_artifact)),
        )
        .route(
            "/ui/api/messages/{mid}/reactions",
            post(routes::add_reaction).merge(delete(routes::remove_reaction)),
        )
        .route(
            "/ui/api/threads/{tid}/pins",
            post(routes::pin_message).merge(delete(routes::unpin_message)),
        )
        .route(
            "/ui/api/workspaces/{wid}/group-dms",
            post(group_dm::open_group_dm),
        )
        .route(
            "/ui/api/group-dms/{id}/messages",
            post(group_dm::post_group_dm_message),
        )
        .route(
            "/ui/api/workspaces/{wid}/dm",
            post(dm::open_dm_conversation),
        )
        .route("/ui/api/dm/{id}/messages", post(dm::post_dm_message))
        .route(
            "/ui/api/workspaces/{wid}/slash-commands",
            no_store(post(slash_commands::create_slash_command)),
        )
        .route(
            "/ui/api/workspaces/{wid}/slash-commands/{cid}",
            delete(slash_commands::revoke_slash_command),
        )
        .route(
            "/ui/api/workspaces/{wid}/deliveries/{did}/replay",
            post(delivery_ops::replay_delivery),
        )
        // A result delivery's replay: the bearer handler, so a session meets
        // the same workspace:write and thread checks a token does.
        .route(
            "/ui/api/threads/{tid}/deliveries/{did}/replay",
            post(routes::replay_thread_delivery),
        )
        // The egress allowlist in the console: a signed-in admin blesses and
        // revokes destinations without holding an admin token.
        .route(
            "/ui/api/workspaces/{wid}/egress-targets",
            post(routes::ui_allow_egress_target).merge(get(routes::ui_list_egress_targets)),
        )
        .route(
            "/ui/api/workspaces/{wid}/egress-targets/{tid}",
            delete(routes::ui_revoke_egress_target),
        )
        // Outbound webhooks in the console, the same bar as the bearer routes.
        .route(
            "/ui/api/workspaces/{wid}/webhooks",
            no_store(post(routes::ui_create_webhook).merge(get(routes::ui_list_webhooks))),
        )
        .route(
            "/ui/api/workspaces/{wid}/webhooks/{whid}",
            delete(routes::ui_revoke_webhook),
        )
        .route(
            "/ui/api/workspaces/{wid}/connections",
            no_store(get(routes::ui_list_connections)),
        )
        .route(
            "/ui/api/workspaces/{wid}/connections/{surface}",
            put(routes::ui_set_connection).merge(delete(routes::ui_clear_connection)),
        )
        .route(
            "/ui/api/operator/reindex-embeddings",
            post(reindex_ops::start_reindex_embeddings),
        )
        // GET on the write router: a workspace-scoped reindex job needs
        // workspace:write to read, which only the write session grants.
        .route(
            "/ui/api/operator/reindex-embeddings/{job_id}",
            get(reindex_ops::get_reindex_embeddings_job),
        )
        .route(
            "/ui/api/members/{id}/notifications/{nid}/read",
            post(routes::mark_member_notification_read),
        )
        .route(
            "/ui/api/members/{id}/notifications/read-all",
            post(routes::mark_all_member_notifications_read),
        )
        .route(
            "/ui/api/approval-gates/{id}/answer",
            post(routes::answer_approval_gate),
        )
        // Prefs console: self-only writes.
        .route(
            "/ui/api/members/{id}",
            patch(routes::set_member_display_name),
        )
        .route(
            "/ui/api/members/{id}/notification-prefs",
            put(routes::set_member_notification_pref),
        )
        .route(
            "/ui/api/members/{id}/delivery-mode",
            put(routes::set_member_delivery_mode),
        )
        .route(
            "/ui/api/members/{id}/slack-account",
            put(slack_answers::link_slack_account)
                .merge(delete(slack_answers::unlink_slack_account)),
        )
        .route(
            "/ui/api/members/{id}/email",
            put(routes::set_member_email).merge(delete(routes::delete_member_email)),
        )
        .route(
            "/ui/api/members/{id}/push-subscriptions",
            post(routes::register_push_subscription),
        )
        .route(
            "/ui/api/members/{id}/channel-follows",
            post(routes::follow_member_channel),
        )
        .route(
            "/ui/api/members/{id}/channel-follows/{cid}",
            delete(routes::unfollow_member_channel),
        )
        .route(
            "/ui/api/members/{id}/thread-follows",
            post(routes::follow_member_thread),
        )
        .route(
            "/ui/api/members/{id}/thread-follows/{tid}",
            delete(routes::unfollow_member_thread),
        )
        // Inside auth (it needs the caller): a double-clicked board button
        // replays its first response instead of writing twice.
        .layer(middleware::from_fn_with_state(
            state.clone(),
            crate::idempotency::middleware,
        ))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            auth::ui_session_or_bearer_middleware,
        ));

    let ui_api = ui_api_read.merge(ui_api_write);

    Router::new()
        .route("/health", get(health::handler))
        .route("/health/live", get(health::live))
        .route("/health/ready", get(health::ready))
        .route("/.well-known/maidan.json", get(federation::well_known))
        .route("/.well-known/maidan-room", get(routes::well_known_room))
        .route("/.well-known/agent-card.json", get(a2a_agent::agent_card))
        .route(
            "/.well-known/oauth-protected-resource/mcp/streamable",
            get(oauth::oauth_protected_resource),
        )
        .route(
            "/.well-known/oauth-protected-resource/mcp/coordinator",
            get(oauth::oauth_protected_coordinator),
        )
        .route(
            "/.well-known/oauth-authorization-server",
            get(oauth::oauth_authorization_server),
        )
        .route(
            "/.well-known/mcp/server-card.json",
            get(server_card::server_card_json),
        )
        .route(
            "/oauth/app/token",
            no_store(post(app_oauth::exchange_app_code)),
        )
        // OAuth 2.1 token and revocation endpoints (public; the client
        // authenticates with HTTP Basic, its secret in the form, or PKCE
        // alone). Both 404 until `MAIDAN_PUBLIC_ORIGIN` is set.
        .route(
            "/oauth/token",
            post(oauth::token::token).layer(middleware::from_fn_with_state(
                state.clone(),
                oauth::token::require_public_origin,
            )),
        )
        .route(
            "/oauth/revoke",
            post(oauth::revoke::revoke).layer(middleware::from_fn_with_state(
                state.clone(),
                oauth::token::require_public_origin,
            )),
        )
        // RFC 7591 dynamic client registration (public by design). 404 unless
        // `MAIDAN_PUBLIC_ORIGIN` is set and `MAIDAN_OAUTH_DYNAMIC_REGISTRATION`
        // is on; the handler reads its own small body.
        .route("/oauth/register", no_store(post(oauth::register::register)))
        // Slack projector ingress: unauthed — Slack authenticates via its
        // request signature (verified in-handler), not a Maidan bearer. Returns
        // 404 unless the projector is configured.
        .route("/integrations/slack/events", post(slack::slack_events))
        // A button pressed in Slack, signed the same way.
        .route(
            "/integrations/slack/interactive",
            post(slack_answers::slack_interactive),
        )
        // GitHub projector ingress: unauthed — GitHub authenticates via its
        // X-Hub-Signature-256, verified in-handler. 404 unless configured.
        .route("/integrations/github/events", post(github::github_events))
        // A workspace's own inbound URLs: unauthed too, verified in-handler with
        // the secret the workspace stored when it connected the surface. One
        // fixed 404 for an unknown workspace, no connection and no secret.
        .route(
            "/workspaces/{wid}/connections/github/webhook",
            post(github::workspace_github_events),
        )
        .route(
            "/workspaces/{wid}/connections/slack/events",
            post(slack::workspace_slack_events),
        )
        .route(
            "/workspaces/{wid}/connections/slack/interactive",
            post(slack_answers::workspace_slack_interactive),
        )
        .route(
            "/integrations/deploys/events",
            post(crate::deploy_ingest::deploy_events),
        )
        .route("/openapi.json", get(openapi::openapi_json))
        .route("/metrics", get(metrics::scrape))
        .route("/", get(landing_page))
        .route("/landing/{name}", get(landing_asset))
        .route("/ui", get(console_index))
        .route("/ui/", get(console_index))
        .route("/ui/{name}", get(console_asset))
        // The console's preview address before it took over /ui.
        .route(
            "/console",
            get(|| async { axum::response::Redirect::permanent("/ui/") }),
        )
        .route(
            "/console/",
            get(|| async { axum::response::Redirect::permanent("/ui/") }),
        )
        // OAuth 2.1 consent page: the member approves or denies a pending
        // authorization request. Signed-in session only (never a bearer);
        // the handler checks `SessionContext::token.is_none()`.
        .route(
            "/ui/oauth/consent",
            get(oauth::consent::consent_page).layer(session_auth.clone()),
        )
        // OAuth 2.1 consent decision: same-origin POST on the signed-in
        // session. Consumes the pending request (single use).
        .route(
            "/ui/api/oauth/consent",
            post(oauth::consent::decide_consent).layer(session_auth.clone()),
        )
        // Grant management page: the member sees which clients hold
        // their consent in this workspace. Signed-in session only.
        .route(
            "/ui/oauth/grants",
            get(oauth::grants::grants_page).layer(session_auth.clone()),
        )
        // Grant revoke: same-origin POST on the signed-in session.
        // Ends the grant's whole token lineage.
        .route(
            "/ui/api/oauth/grants/{gid}/revoke",
            post(oauth::grants::revoke_grant).layer(session_auth),
        )
        .route("/llms.txt", get(llms_txt))
        .merge({
            #[cfg(feature = "bootstrap")]
            {
                bootstrap
            }
            #[cfg(not(feature = "bootstrap"))]
            {
                Router::new()
            }
        })
        .merge(auth_routes)
        .merge(ui_api)
        .merge(ws_only)
        .merge(a2a)
        .merge(share)
        .merge(protected)
        // An unknown path and a known one asked with the wrong method answer
        // with a problem like every other client error, not axum's empty body.
        // The 405 keeps axum's `Allow` header.
        .problem_fallbacks()
        // Innermost of the shared layers, so a panic in a handler or in a
        // route group's own middleware (auth, quota) becomes a 500 problem
        // that the metrics, rate limiter and request id still see.
        .layer(panic_guard::layer())
        // Compression wraps the panic guard (a panic's 500 problem encodes
        // like any other body) and sits inside metrics, so the recorded
        // response is the encoded one that left the server. What it must
        // never encode — event streams, upgrades — is in compression.rs.
        .layer(crate::compression::layer())
        .layer(middleware::from_fn(metrics::middleware))
        // Room-LSN sits *inside* the rate limiter: a later `.layer` is the
        // outer one, so this order makes the limiter outermost. It used to wrap
        // the limiter, which meant a 429 — the response whose job is to stop
        // work — still ran `MAX(id)` against the primary, and an
        // unauthenticated client could force one database round-trip per
        // request with nothing able to shed it.
        .layer(middleware::from_fn_with_state(
            state.clone(),
            room_lsn::middleware,
        ))
        // Inside the rate limiter, so a refused rebinding attempt still counts.
        .layer(middleware::from_fn_with_state(
            state.clone(),
            crate::rebinding::middleware,
        ))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            rate_limit::middleware,
        ))
        // Shedding sits outside the rate limiter and every credential check,
        // so a refused request costs no Redis round-trip, token lookup or
        // pooled connection.
        .layer(middleware::from_fn_with_state(
            state.clone(),
            load_shed::middleware,
        ))
        // Response headers are marked sensitive before the trace layer logs
        // them; request headers are marked before it makes its span.
        .layer(trace_redaction::response_layer())
        .layer(trace_redaction::trace_layer())
        .layer(trace_redaction::request_layer())
        .layer(middleware::from_fn(request_id::middleware))
        // Outside the request-id span so the exported server span's parent
        // is the caller's trace, not an internal child.
        .layer(middleware::from_fn(trace_context::middleware))
        // Outermost, so every answer the hosted Worker sees says which
        // environment this process started with, refusals included.
        .layer(middleware::map_response(crate::env_fingerprint::stamp))
        // Cap request bodies before extractors buffer them.
        .layer(DefaultBodyLimit::max(max_body_bytes_from_env()))
        .with_state(state)
}

#[cfg(test)]
mod body_limit_tests {
    use super::*;

    #[test]
    fn max_body_bytes_parses_and_falls_back() {
        assert_eq!(parse_max_body_bytes(None), DEFAULT_MAX_BODY_BYTES);
        assert_eq!(
            parse_max_body_bytes(Some("  ".into())),
            DEFAULT_MAX_BODY_BYTES
        );
        assert_eq!(
            parse_max_body_bytes(Some("nope".into())),
            DEFAULT_MAX_BODY_BYTES
        );
        assert_eq!(
            parse_max_body_bytes(Some("0".into())),
            DEFAULT_MAX_BODY_BYTES
        );
        assert_eq!(parse_max_body_bytes(Some("4096".into())), 4096);
    }

    #[test]
    fn artifact_max_body_bytes_parses_and_falls_back() {
        assert_eq!(
            parse_artifact_max_body_bytes(None),
            DEFAULT_ARTIFACT_MAX_BODY_BYTES
        );
        assert_eq!(
            parse_artifact_max_body_bytes(Some("0".into())),
            DEFAULT_ARTIFACT_MAX_BODY_BYTES
        );
        assert_eq!(
            parse_artifact_max_body_bytes(Some("545259520".into())),
            545_259_520
        );
    }
}

#[cfg(test)]
mod form_action_tests {
    use super::*;

    #[test]
    fn every_page_that_posts_sign_up_lets_the_provider_redirect_through() {
        let provider = "https://team.cloudflareaccess.com";
        for policy in [
            CONSOLE_CSP,
            CONSOLE_CSP_TURNSTILE,
            LANDING_CSP,
            LANDING_CSP_TURNSTILE,
        ] {
            let widened = widen_form_action(policy, Some(provider));
            assert!(
                widened.contains(&format!("form-action 'self' {provider};")),
                "{widened}"
            );
            assert_eq!(widened.matches("form-action").count(), 1, "{widened}");
        }
    }

    #[test]
    fn without_a_provider_the_policy_is_unchanged() {
        assert_eq!(widen_form_action(CONSOLE_CSP, None), CONSOLE_CSP);
    }
}
