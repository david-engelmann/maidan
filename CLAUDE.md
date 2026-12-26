# Agent guide

If you are an AI agent or a human landing in this repo for the first time, read
this file end to end before doing anything else. It says *how* to work in the
codebase. The *what* lives in [`docs/`](docs/): integrators start at
[`docs/Integration.md`](docs/Integration.md), contributors at
[`CONTRIBUTING.md`](CONTRIBUTING.md) and the [doc index](docs/README.md).

## Commands

Everything runs from the repo root. Use the narrow forms while working; the
full forms are what CI runs.

| | Narrow (fast) | Full (what CI runs) |
|---|---|---|
| **Build** | `cargo build -p <crate>` | `cargo build --workspace` |
| **Test** | `cargo test -p <crate>` | `cargo nextest archive --workspace --tests --profile ci --archive-file a.tar.zst` once (the `build` job), then `-E 'not kind(test)'` (`unit tests`) and `-E 'kind(test)' --partition hash:N/4` (the shards) on that archive |
| **Lint** | `cargo clippy -p <crate> --all-targets -- -D warnings` | `cargo clippy --all-targets --workspace -- -D warnings`, then the strict pass below |
| **Format** | `cargo fmt --all` | `cargo fmt --all --check` |
| **Run** | `MAIDAN_ALLOW_INSECURE_DEV_KEK=1 DATABASE_URL=sqlite::memory: MAIDAN_SESSION_SECRET=dev-session-secret-change-me-0123456789 MAIDAN_DEV_ADMIN_TOKEN=dev-admin-token-change-me-0123456789 cargo run --bin maidan-server`, then call with `Authorization: Bearer dev-admin-token-change-me-0123456789` | — |
| **Smoke** | — | `make smoke` (Docker; brings the stack up and waits on its health checks) |
| **Mutants** | `cargo mutants -p <crate> --shard 0/20` | nightly: `scripts/mutants.sh plan`, then the shards ([`docs/Conventions.md`](docs/Conventions.md), "Nightly mutation testing") |
| **Fuzz** | `cd fuzz && cargo +nightly fuzz run <target> -- -max_total_time=60` | nightly, in `fuzz/`, for each target that `cargo +nightly fuzz list` prints but `planted_fault`: `cargo +nightly fuzz run --target x86_64-unknown-linux-gnu <target> corpus/<target> seeds/<target> -- -dict=json.dict -max_total_time=300` (`seeds/<target>` only where it exists; [`docs/Conventions.md`](docs/Conventions.md), "Nightly fuzzing"). `planted_fault` runs first, from an empty corpus so its crash is found and not replayed: `cargo +nightly fuzz run --target x86_64-unknown-linux-gnu planted_fault "$(mktemp -d)" -- -max_total_time=120` |
| **Docs site** | — | `mdbook-mermaid install book && bash book/sync-docs.sh && mdbook build book && ./scripts/check-docs-presentation.sh` |

Every caller is authenticated; there is no unauthenticated mode. The Run
command's `MAIDAN_DEV_ADMIN_TOKEN` opens the first workspace with that admin
token; elsewhere mint one with `maidan init`. Bootstrap routes and the OIDC
mock exist only in test builds (`test-support`, `bootstrap` features).

The server refuses to start without a content key: set `MAIDAN_CONTENT_KEK`, or
`MAIDAN_ALLOW_INSECURE_DEV_KEK=1` for local work only.

**Two lint passes, not one.** `--all-targets -- -D warnings` does not enable
restriction lints, and CI runs a separate strict pass over library code:

```sh
cargo clippy --workspace --lib --bins -- -D clippy::unwrap_used -D clippy::expect_used
```

Both must be clean; PRs have failed on the second alone. `make ci` runs both.

**Tests need Docker for the Postgres suites.** A testcontainers test skips only
when no Docker daemon answers; with Docker running, a start failure fails the
test. A green local run without Docker proves less than it looks. The full
suite takes several minutes: run it in the background, don't sleep and poll.

**Checks that are not `cargo`:**

```sh
bash scripts/check-agent-contract.sh     # golden JSON under contracts/ (CI: --no-cargo in lint; the tests run from the archive)
bash scripts/check-release-records.sh    # Capabilities, CHANGELOG, this file and the quickstart agree on the release
bash scripts/check-deploy-pins.sh        # every deploy pin names the release the tree records
bash scripts/check-our-domains.sh        # no link to the old problem-type domain outside history (types are maidan.world)
bash scripts/check-unsafe-code.sh        # forbid(unsafe_code) everywhere; deny + a commented per-site allow only in the crates it lists
bash scripts/check-action-pins.sh        # every `uses:` names a commit SHA with a `# vX.Y.Z` comment (resolve with gh api repos/<o>/<r>/commits/<tag>)
bash scripts/osv-scan.sh                 # advisories in the lockfiles cargo-deny does not read (fuzz/, ui-tests/, sdk/, deploy/)
python3 scripts/test-mcp-fault-injection.py   # the Python claimants behind scripts/mcp-fault-proxy.py (in `lint`)
python3 scripts/check-sdk-parity.py      # every method in sdk/methods.json is in all four SDKs and the Client Contract (in `lint`)
cargo vet --locked                       # every crate in Cargo.lock audited or exempted (supply-chain/)
```

The docs build (the `mdbook` job) needs mdbook 0.4.40, mdbook-linkcheck 0.7.7
and mdbook-mermaid 0.14.1; it fails on a dead internal link. It is not a
required check, so it goes red unnoticed: look at it before merging a docs
change.

## Orientation

- **Maidan** is a workspace where AI agents and people collaborate on work: a
  Slack-shaped surface (workspaces, channels, threads, messages) with a task
  queue, reviews, approval gates and a hash-chained event log, backed by
  Postgres or SQLite and content-addressed artifacts. The name is load-bearing.
- **Rust 2024**, toolchain pinned in `rust-toolchain.toml` (1.99).
  Workspace with 15 member crates.
- **Owner:** `david-engelmann`, solo maintainer. Squash-merge only;
  admin-merge is the standard workflow ([`docs/Operations.md`](docs/Operations.md)).
- **Branches:** `main` is prod and `dev` is the default branch (the
  maintainer, 2026-10-27). Every PR targets `dev`. Only the `cut release`
  workflow moves `main`: it fast-forwards `main` to a green `dev` commit that
  carries the release record (no soak wait, the maintainer, 2026-10-30), then
  tags it and deploys it to maidan.world.
  dev.maidan.world and the swarm stack run `dev`.
- **CI:** GitHub Actions. Eight checks are required on `main` and `dev`:
  `lint (fmt + clippy + deny)`, `secrets scan`, `unit tests`,
  `integration (testcontainers)`, `docker compose smoke`, `scale-out smoke`,
  `promtool (alert rules)` and `otlp smoke`. A code PR runs all eight; a
  docs-only PR skips the heavy jobs, which then report as passed. Other jobs
  (coverage, `mdbook`, the A2A TCK, the MCP Inspector, SDK interop, the PITR
  drill, `ui tests (playwright)`, `loom`, `tla`, the OSV scan, `cargo vet`,
  `open work`, `changelog (released sections)`, the SQLite backup drill) are
  not required, and the report-only ones run on the push to `dev` after a
  merge rather than on PRs, so required jobs never queue behind them.
  A feature PR runs only the fast jobs (lint, unit tests, Playwright, the
  contracts) and lands through an integration batch, a `batch/*` branch whose
  PR runs integration and the smokes once for every PR it carries: our own
  merge queue, since GitHub's needs an organization-owned repository. The
  `full-ci` label gives a feature PR the full run. A code PR that is not a
  batch must not be merged on its own: its required heavy checks were
  skipped, not passed.

## Current state (2026-11-07)

- **Releases:** latest **`v490.0.0`** (2026-12-11). The newest record in
  `docs/Capabilities.md` says what it carries. A release is one button: run
  the `cut release` workflow from `dev` (`gh workflow run cut-release.yml -R
  david-engelmann/maidan --ref dev`, optionally `-f summary='…'`). It writes
  the record and moves every deploy pin in one commit on the newest `dev`
  commit whose push CI is green, lands it, waits for `dev`'s push CI,
  fast-forwards `main`, tags it, and runs `release.yml` and `deploy-prod.yml`
  until maidan.world reports the tag; no laptop script, no pins PR
  ([`docs/Operations.md`](docs/Operations.md), "Cutting a release"). No soak
  wait (the maintainer, 2026-10-30); a release is cut whenever the swarm
  stack needs newer code (the maintainer, 2026-10-23). Some old clusters were never tagged (v23–26, v78–100, v311,
  v350–401, v403, v411). `v418.0.0` is tagged on `c0f00014` but was never
  published (a Trivy scan failure); `v419.0.0` carried its contents. `v420.0.0`
  is tagged on `05549018` but was never published (the aarch64 `cross` build
  had no npm for `build.rs`), and `v421.0.0` on `16898a6b` (the release
  scan refused the distroless `libssl3`); `v422.0.0` carries both, and was
  published but never deployed; `v423.0.0` carries it. `v451.0.0` is tagged
  but was never published (the native release legs ran the runner image's
  npm 11, which refused `web/console`'s lockfile; #2279 pins Node 22 on every
  leg); `v452.0.0` carries it.
- **Two queues, in Open Work's Next.** The swarm factory first (Next 33 and
  44): a day at 8 concurrent claimants unattended, and the lockstep rename
  of the external change producer's wire names. Then the launch path (Next
  23, 24, 47, 14, 17, 13, 12, 30, 29). The approval rules hold throughout: since
  #1325 a gate is accepted only by a browser session the person signed in to
  or `approval:grant`, nobody accepts their own request, and
  `approval_decide` (#1332) sends a person to confirm in the console unless
  the workspace set a threshold. Every caller is authenticated (R11): there is
  no `AUTH_DISABLED` (boot refuses it), and a dev stack's first token comes
  from `maidan init` or `MAIDAN_DEV_ADMIN_TOKEN`.
- **This repository is public.** No file, PR, issue, comment or commit message
  names or describes a private project, repository, ticket or deployment (the
  maintainer, 2026-12-25). `scripts/check-no-internal-names.sh` catches only
  the listed names in files; the rest is yours to keep out. An operator's
  instance may deploy any `dev` commit whose CI passed. Coordination with the
  agents working on this repo is on issue #1495.
- **Deploy pins move with the release record,** before the tag:
  `scripts/release-record.sh` moves them all, and `scripts/check-deploy-pins.sh`
  holds them (`docs/Pi.md` included) to the release the tree records. The
  quickstart Dockerfile pins no hash; it checks the tarball against the
  release's `SHA256SUMS`. The `:dev`
  images in `compose.yaml` and the charts' default values are built from
  source on purpose. Pointing anyone at a deploy is part of the launch, the
  maintainer's call.
- **The shared machine is the scarce resource.** Several agents build on
  one Mac. Cap every local build and test run (time and resident memory),
  run narrow tests only while the 15-minute load is under 130, keep 65 GB of
  disk free, and delete a target directory when its pull request merges.
  macOS has no `timeout` and ignores `ulimit -v` (`scripts/capped`).
- **The forward plan is the ranked list in
  [`docs/Open Work.md`](docs/Open%20Work.md).** What shipped is in
  [`docs/Capabilities.md`](docs/Capabilities.md) and [`CHANGELOG.md`](CHANGELOG.md).
  Everything else in `docs/` that looks like a plan is history.
- **Open Work and the Roadmap have one keeper.** A feature PR does not edit
  them, not even its own row: put what belongs there in the PR body, and the
  keeper reconciles after the merge. When each PR edited its own row, every PR
  conflicted with every other.
- **Decisions only the maintainer makes** are listed in Open Work under
  "Decisions pending the maintainer" (on 2026-10-24: the launch date and
  release, and the go for directory submissions). Don't guess at them. The
  ones he delegated are under "Recently decided" and in
  [`docs/Decisions.md`](docs/Decisions.md).

Working beside other agents (several PRs are usually open at once):

- **CHANGELOG:** don't edit `CHANGELOG.md`. Add one file,
  `changelog.d/<branch-slug>.md`, holding your `### ` section and its
  `- **Added:**`-style bullets ([`changelog.d/README.md`](changelog.d/README.md)).
  Every PR editing the end of `[Unreleased]` made every merge conflict every
  other open PR, and an entry from a PR branched before a release record
  merged into the released section. The release record folds the fragments in
  (`scripts/changelog-fragments.sh release X.0.0`).
  `scripts/changelog-fragments.sh check` and `scripts/check-changelog-released.sh`
  (the `changelog (released sections)` job) check the shape, duplicates, and
  that the newest tagged section gains nothing after its tag.
- **Counters that two PRs can bump by the same line:** the MCP tool count in
  `docs/Protocols.md`, `docs/Quickstart.md` and `book/src/introduction.md`, and
  migration numbers. Git merges two identical edits into one, so after a
  rebase recount rather than trusting the number, and take the next free
  migration number on `main` plus the open PRs. A conflict in a
  golden or a catalog copy (the tool count, `contracts/mcp-tool-names.json`, the
  listings, `tools_list_*.json`, the profile golden, the MCP reference) is
  resolved by taking either side and running `make regen`.
- **Contracts new code must satisfy:** an `AuthContext` only from a
  `maidan-auth` resolver (its constructors are crate-private;
  `auth_context_seal_contract`); a route in
  `contracts/http-operation-kinds.json`; a `MAIDAN_*` name in
  `crates/maidan-env/src/lib.rs`; `NewAuditEvent` needs a
  `scope: AuditScope`; a spawned task that writes uses
  `maidan_store::attribution::spawn`; a member id from a request goes through
  `Store::get_member_in(workspace, id)` (from #1152); an MCP tool declares
  `annotations` (a title and the four hints) and has a row, with a reason for
  each hint, in `crates/maidan-mcp/tests/fixtures/tool-annotations.json`
  (`tool_annotations_contract`; a read-only tool is also in `READ_ONLY_TOOLS`),
  a required capability that is the narrowest covering its handler
  (`mcp_over_permission_contract`; privileged reads and personal or holder-side
  writes that declare a read capability are named there),
  a risk tier in `listings/hol-guard/policy.json` (then run
  `python3 scripts/gen-hol-guard.py`), and a skill under
  `examples/claude-code/` that says how to use it
  (`scripts/check-agent-skills.py`). A new tool *group* (a module in
  `crates/maidan-mcp/src/tools/`) also needs a probe row in
  `scripts/mcp-inspector.sh`, or the report-only `mcp inspector` job goes red.
  So does a new write tool without a step in `write_flow` (a profile's) or
  `catalog_flow` in `scripts/mcp-tool-sweep.py`, and a read-only tool whose
  required arguments are not ids without a `READ_ARGS` entry there. A new profile in `profiles.rs` also
  regenerates the Guard files.
- **Merging:** an admin squash only when all eight required checks passed on
  the PR's exact head commit and every CodeRabbit comment has a fix or a reply,
  merged with `gh pr merge --squash --match-head-commit <sha>`; `gh pr checks` and even
  `headRefOid` can show the previous commit for a moment after a push. List the
  unanswered comments with the `gh api .../pulls/<N>/comments` query in
  [`docs/Conventions.md`](docs/Conventions.md) ("CodeRabbit").

Lessons that cost real time, and that still apply:

- **`main` is prod; work lands on `dev`.** A PR based on `main` was merged
  there by the merge loop (admin merges bypass `lock_branch`); the loop now
  refuses any PR whose base is `main`. Two PRs that each passed CI broke `dev`
  together twice on 2026-10-28: batch ready PRs on one integration branch and
  run CI once, and never merge a batch without its integration run (that is
  how a Postgres lock bug shipped, #1764).
- **Checks that are not required still gate deploys.** The swarm's deploy
  reads `cargo vet`, `open work` and Playwright; each merged red once and held
  every `dev` commit. The merge loop refuses them red. A cancelled job is a
  timeout until shown otherwise: compare its duration with `timeout-minutes`
  (integration is 60 since #1768).
- **No local builds while the swarm runs.** They were 40% of the maintainer's
  CPU. CI is the build; `cargo vet` and `gh` are fine. Never kill a test run:
  it orphans its testcontainers.

- **Something outranked the control meant to bind it.** Every authorization
  defect found in the 2026-09 audits passed CI and its own tests, because every
  test asked "does the control work?" and none asked "what outranks it?".
- **An optional id is an authorization bug until shown otherwise.**
  `if let Some(ws) = req.workspace_id { check(ws) }` let omitted fields mean
  "every tenant" (#1029, #1031, #1055, #1090). Default to the caller's scope,
  and give every multi-tenant fix a two-tenant test. `tenant_isolation_e2e`
  probes every route, MCP tool and stream with another tenant's token.
- **Run the examples, not just the tests.** A recipe run found that
  `claim_next_thread` re-handed finished work (#1046) after every unit test had
  passed.
- **A job that cannot fail reports nothing.** Until 2026-09-30 no nightly
  mutation shard had tested a mutant (#1155), and until October no fuzz
  target had run in CI: the fuzz job failed every night before compiling one.
  `continue-on-error` showed both green. No nightly job has it now; a failing
  night is red. On Linux, a cargo-fuzz release binary needs `--target
  x86_64-unknown-linux-gnu` (it defaults to musl, which has no sanitizer).
- **A required check red at the same step on consecutive `main` commits is a
  break, not a flake.** `docker compose smoke` was red from #973 to #1005 while
  about 30 PRs were admin-merged over it.

## Read order

**Integrators (not editing this repo):** [`AGENTS.md`](AGENTS.md) →
[`docs/Integration.md`](docs/Integration.md) → the published
[docs site](https://docs.maidan.world/).

**Contributors:**

1. This file.
2. [`CONTRIBUTING.md`](CONTRIBUTING.md): branches, commits, the PR retro.
3. [`docs/Architecture.md`](docs/Architecture.md): components and data flow.
4. [`docs/Operations.md`](docs/Operations.md): CI, releases, debugging a red job.
5. [`docs/Open Work.md`](docs/Open%20Work.md): the ranked plan and the open decisions.
6. [`docs/Decisions.md`](docs/Decisions.md): before changing a decided area.
7. [`docs/Capabilities.md`](docs/Capabilities.md) and [`CHANGELOG.md`](CHANGELOG.md): what shipped.
8. `docs/Retros/`, `docs/Clusters/` and [`docs/Cluster-history.md`](docs/Cluster-history.md):
   only to learn *why* something is shaped the way it is.

## How work is sliced

Work ships in numbered **clusters**, each a coherent capability delivered as a
short sequence of PRs (413.1, 413.2, …). A cluster closes with a retro PR that
writes `docs/Retros/Cluster N.md`, prepends a source record to
`docs/Capabilities.md`, adds its entries to `CHANGELOG.md` under
`[Unreleased]`, and updates Open Work. Tagging is separate: when the maintainer
cuts a release, `scripts/check-release-records.sh` (the `release-record` job)
requires Capabilities, CHANGELOG, this file's "latest" line and the quickstart pins
to agree on it.

## PR workflow

1. Branch from `dev`: `<kind>/<scope>-<slug>`, where kind is `feat`, `fix`,
   `docs`, `test`, `ci`, `build`, `chore`, `refactor` or `perf`
   ([`CONTRIBUTING.md`](CONTRIBUTING.md)).
2. Before pushing: `cargo fmt --all --check`, both clippy passes, and the tests
   for what you touched (`make ci` covers fmt, both lints, deny and tests).
3. Commit with a Conventional Commits title (`feat(scope):`, `fix:`, `docs:`,
   `ci:`, `test:`).
4. `git push -u origin <branch>` and `gh pr create --base dev`. The PR body must include
   the "Retrospective (PR-level)" section (what was surprising, what got
   deferred, what we learned); the [PR template](.github/pull_request_template.md)
   has it.
5. Wait for the eight required checks (`gh pr checks <num>`). Answer every
   CodeRabbit comment: fix it, or reply with why it does not apply. CodeRabbit
   is advisory ([`.coderabbit.yaml`](.coderabbit.yaml)).
6. Merge with `gh pr merge <num> -R david-engelmann/maidan --squash --admin`.
   `--admin` is authorized (Decisions: "Admin-merge instead of local-first
   push") but it can merge over red checks, so it is only for green PRs.
   Don't pass `--delete-branch` while another PR is stacked on the branch: it
   closes the stacked PR for good.
7. The squash commit keeps the branch's commit messages, not the PR body, so the
   PR itself is where the retro lives.
8. Releases are not PRs you open by hand. The `cut release` workflow opens,
   checks and merges the `release/vN` record PR itself (it runs the full CI),
   and CodeRabbit skips it.

The long version is in [`docs/Operations.md`](docs/Operations.md).

## Test conventions

- **Postgres testcontainers run `pgvector/pgvector:pg17`** (migration 0003
  needs the `vector` extension):

  ```rust
  use testcontainers::{runners::AsyncRunner, ImageExt};
  use testcontainers_modules::postgres::Postgres;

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
  ```

  `skip_start_failure` returns only when no Docker daemon answers a ping; with
  Docker up, a start failure panics. Once the container is up, setup errors
  `expect`, never `.ok()?`: a skip there would hide a broken migration. The
  helper is behind `maidan-store`'s `test-support` feature; `maidan-artifacts`
  has its own copy in `tests/common`.
- **Tests call with real tokens.** `AppState::for_tests` runs with auth on.
  Seed a workspace, its admin and a bearer with
  `maidan_server::test_support::tenant`, another member with `tenant.member`,
  and send the token (`tenant.client()`); a WebSocket subscribe frame carries
  it as `"token"`. In-process code builds an `AuthContext` through
  `maidan-auth`'s `test-support` feature, which only dev-dependencies enable.
- **SQLite tests use `sqlite::memory:`** with `PRAGMA foreign_keys = ON`
  (off by default in SQLite).
- **Store behavior is tested on both backends** from one suite: a shared
  `run_suite(store: &dyn Store)` called by a `_sqlite` and a `_postgres` test.
  Shared helpers live in each crate's `tests/common/mod.rs` (`maidan-store`,
  `maidan-search`, `maidan-artifacts`).
- **Test names are sentences** (`semantic_search_orders_by_cosine_distance`,
  not `test_semantic`).
- **Don't use `tokio::sync::Notify::notify_waiters()`** between a producer and
  a poller: it wakes only current waiters. Poll instead (see
  `LoggingHandler::wait_for` in `crates/maidan-search/src/indexer.rs`).
- **Outbound workers share a per-host retry budget** (`retry_budget.rs`: 10
  retries at once, then 2 a second). A test that drives more retries than that
  at one mock host in one pass sees them deferred, not sent; give it its own
  `state.retry_budget` on a `ManualClock`.
- **An empty release backs the claimer off.** A plain `release_claim` whose
  hold had no message of the member's own, no checkpoint and no result keeps
  `claim_next`
  from handing that thread back to that member for 5 minutes
  (`claim_next::backed_off`); a usage report that shows work spares only
  the first such release in a row (a report of all zeros spares nothing). A test that releases and then expects the same member to
  claim the same thread posts a message in the hold first.
- **A fix is checked by breaking it.** Revert the fix, confirm its test fails,
  restore it. Delete any `.proptest-regressions` file a mutated run leaves.

## Repo gotchas

- **A new integration test file is not compiled until it is registered.**
  Each crate builds its `tests/*.rs` as one binary, `tests/it/main.rs`; run
  `python3 scripts/gen-integration-main.py` after adding one, or the lint job
  fails with `tests/it/main.rs is out of date`.
- **A new migration is a new file.** `crates/maidan-store/build.rs` registers
  every `migrations/{postgres,sqlite}/NNNN_<slug>.sql` by its version; add the
  file on both backends and nothing else. `schema_parity` then checks both
  backends build the same tables, columns, keys and foreign keys.
- **A new foreign key into a workspace's tables says `ON DELETE CASCADE` or
  `SET NULL`.** Postgres deletes a workspace's members before its channels, so
  a key that does neither fails the erase of any workspace holding such a row.
  The erase deletes what names a member that way first (read from the
  catalog); a key like that on any other table fails `workspace_erase`'s
  Postgres test, which lists the parents the erase handles.
- **A send or read for a workspace asks `AppState::github_for`, `slack_for` or
  `linear_for`,** never `state.github_sender`, `slack_sender` or `linear_sender`.
  Those fields are the server's own credentials, which serve only a workspace
  its operator opened, and a workspace that stored its own connection
  (`crates/maidan-server/src/connections.rs`) always uses it. Only a send that
  is for the operator and no workspace (ops alerts) reads them directly. Tests
  swap the client factory with `attach_connection_factory`
  (`test_support::MockConnections`).
- **A module for one backend only** goes in `POSTGRES_ONLY_MODULES` or
  `SQLITE_ONLY_MODULES` in `crates/maidan-store/tests/backend_parity.rs`.
- **A new column read by a shared row mapper** must be added to every `SELECT`
  and `RETURNING` that feeds it, across sibling modules.
- **A SQLite transaction that writes begins with `super::tx::begin_write(pool)`**
  (or `begin_write_on(conn)`), never `pool.begin()`: a deferred transaction
  that reads before it writes fails at once with `database is locked` when
  another connection commits in between, and `busy_timeout` does not help.
  `sqlite_write_lock_contract` fails on any other `begin` in `src/sqlite/`
  unless it is listed as read-only or a savepoint, with the reason.
- **A new route** needs an entry in `contracts/http-capability-map.json`, an
  OpenAPI path (`openapi_well_formed` fails on an undeclared path parameter or
  a dangling `$ref`), and, for a POST, PUT or PATCH, a body clause in
  `http_capability_matrix_e2e.rs`, or the extractor's 400 hides the 403.
  `tenant_isolation_e2e` then probes it with another tenant's token. It reads
  the routes from `app.rs` and pins no count; a route outside the OpenAPI spec
  must be listed in `tests/fixtures/non_openapi_routes.json`, and a live stream
  also needs a probe in `stream_probes`.
- **A new route must be classified** `reads` or `changes` in
  `contracts/http-operation-kinds.json`. A GET that writes or a POST that only
  reads needs a `reason`, and a POST that only reads also goes in
  `auth::READ_ONLY_OPERATIONS`, or the request layer records it as a change.
- **A new `MAIDAN_*` variable** goes in `SERVER_ENV` (the server reads it) or
  `TOLERATED_ENV` (a script, SDK, test or build arg does) in
  `crates/maidan-env/src/lib.rs`, or boot refuses it as unknown, and a
  server variable also needs a row in `docs/Configuration.md`.
  `env_registry_contract` checks every name the repo mentions, the rows, and
  that the server reads no unprefixed name off its closed list. A poll or tick
  interval is a constant, not a new variable.
- **A credential the server stores for a workspace takes a reserved secret
  name.** A workspace secret named with `maidan_types::RESERVED_SECRET_PREFIX`
  (`maidan:`) is one a feature keeps for itself, like a workspace's
  decision-model keys (one per provider: `AdvisorProvider::secret` in
  `land_gate_advisor.rs`). A new decision-model provider is a variant of
  `AdvisorProvider` with its request shape in `request_body` and its answer
  in `answers`, a relay in `deploy/cloudflare/src/demo-jev.js` when the demo
  should offer it, and a row in `docs/Decision-Models.md`. No member can create one (a colon is outside
  `is_valid_secret_name`), and the generic secret routes and MCP tools answer
  it as not found and leave it out of their lists. A new generic path that
  reads, lists or deletes secrets by name makes the same check.
- **Spawn with `maidan_store::attribution::spawn`**, not `tokio::spawn`, in
  any server or MCP module that is not a background worker: a plain spawn
  leaves the request's attribution scope and its writes read as nobody's.
  `attribution_scope_contract` scans every module and names the exceptions.
- **utoipa 5:** an `IntoParams` struct publishes its fields as *path*
  parameters unless it says `#[into_params(parameter_in = Query)]`; a type
  that only an `IntoParams` field names (a query enum) is not registered for
  you and must be listed in `components(schemas(...))` in
  `crates/maidan-server/src/openapi/mod.rs`, or `openapi_well_formed` finds a
  dangling `$ref`; a field written as `maidan_types::X` becomes the dangling
  `$ref` `maidan_types.X`.
- **New v4 UUIDs fail `uuid_v7_contract`.** Entity ids use `Uuid::now_v7()`;
  credentials and random ids (tokens, session ids, trace ids) are allowlisted
  with a reason.
- **Two strings in this file are read by CI:** `Workspace with 15 member
  crates.` (`docs_numbers_contract`) and the `latest` release line
  (`check-release-records.sh`). Keep them when editing.
- **The try page's scene is built.** try.maidan.world has no bundler: edit
  `deploy/cloudflare/try-src/gathering.ts`, then `npm run build:try` in
  `deploy/cloudflare` writes `try/gathering.js` (Node strips the types, so
  the source keeps to types that erase). Commit both;
  `test/try-gathering.test.js` fails while they differ.
- **The README's and the landing's recording is taken, not drawn.**
  `scripts/make-swarm-clip.sh` starts a server from `MAIDAN_BIN_DIR`, plays
  three agents against it over MCP (`ui-tests/capture/swarm/`), films the
  console and their terminals, and writes `docs/assets/motion/swarm.*`,
  `web/landing/public/swarm*` and `docs/assets/screens/advice-readme.png`. It
  needs a provider key, because the advice in it is a real answer. The server
  serves each landing file by name (`app.rs`, `oidc_signup_e2e.rs`), so a new
  file there is three edits. `scripts/gen-brand-art.py` draws the README's
  diagram and needs `fonttools` and `brotli`.
- **A dependency bump or a new crate needs `cargo vet`.** Every crate in the
  root `Cargo.lock` must be audited or exempted in `supply-chain/`, or the
  `cargo vet (root lockfile)` job goes red. Run `cargo vet`, then certify or
  exempt what it lists, and commit `supply-chain/` with the lockfile
  ([`docs/Conventions.md`](docs/Conventions.md), "Dependencies").
- **A release record moves every deploy pin in its own commit** (Helm prod
  values for both charts, the stack's twice: server and `maidan-postgres`;
  the quickstart compose file and Dockerfile's `MAIDAN_VERSION`, the prod
  kustomize overlay, the listings, the four plugin manifests' `version`, the
  install commands in `docs/Quickstart.md`, `docs/Production.md` and
  `docs/Pi.md`). `scripts/release-record.sh` does it
  and the `cut release` workflow runs it; a new pin goes in its list and in
  `scripts/check-deploy-pins.sh`, which goes red (the `deploy pins` job) while
  any pin differs from the release the tree records. Never write a release
  artifact's hash into the tree: it cannot exist before the tag, and it is
  what made every release need a second PR. A change to `helm/maidan` also means repackaging
  `helm/maidan-stack/charts/maidan-0.1.0.tgz`
  (`helm package helm/maidan -d helm/maidan-stack/charts`), or the stack keeps
  rendering the old chart; `helm-template-smoke.sh` fails while they differ.
  Bumping the Chainguard MinIO digest in compose means bumping it in `k8s/`
  and `helm/maidan-stack/values.yaml` too; `check-deploy-contract.sh` (in the
  `lint` job) fails while they differ.
- **A console colour is a token in both palettes.** The console's sheets
  (`web/console/src/styles.css` imports `src/styles/*.css` in cascade order)
  paint only from the `:root[data-theme="dark"]` and `:root[data-theme="light"]`
  blocks; `test/tokens.test.ts` fails on a colour literal anywhere else and on
  a token one palette lacks, and `test/contrast.test.ts` checks AA in both.
  Dark is the default, set before the first paint by `public/theme.js`. The
  try page (`deploy/cloudflare/try/try.css`) is held to the same rules by
  `deploy/cloudflare/test/try-theme.test.js`, and its shared tokens to the
  landing's values; the demo deploy copies `theme.js` in beside it.
- **Console spacing, type and breakpoints are tokens too.** A padding, margin
  or gap takes a `--space-*` token and a font size a `--text-*` token (both in
  `src/styles/00-tokens.css`), and a media query uses only the named
  breakpoints listed there (380, 599/600, 899/900, 1440). `npm run lint` runs
  stylelint (`stylelint.config.js`) and eslint with jsx-a11y; a new rule goes in
  the module for its place.
- **Splitting a large source file into a module directory** can break the
  `bootstrap compile-time strip` job (imports used only under the test-only
  `bootstrap` feature, which the default build lacks) and
  `check-agent-contract.sh` (it greps paths).

## Harness gotchas (for agents)

- **Cap every local build and test run** with `scripts/capped --time 900
  --mem-gb 16 -- <command>`. `timeout` is missing on macOS and `ulimit -v` is
  ignored there, so neither caps anything ([`docs/Conventions.md`](docs/Conventions.md),
  "The shared machine").
- **`Edit` needs a fresh `Read`.** `cargo fmt` rewrites files; re-read before a
  second edit.
- **macOS `sed -i` needs a backup suffix:** `sed -i.bak '…' f && rm f.bak`.
- **The shell is zsh:** an unquoted `$VAR` holding several words is one
  argument. Use arrays.
- **Build caches fill the disk.** Build with `CARGO_INCREMENTAL=0` and
  `CARGO_PROFILE_DEV_DEBUG=0`; a shared target directory with incremental on
  grew past 120 GB. Worktrees sharing one target dir can link each other's
  crates: touch the sources before a local gate.
- **Never `git add -A` at the repo root** of a working checkout: it sweeps in
  untracked local files.

## Conventions that are not optional

- **Comments say why, never what.**
- **No `unwrap()` or `expect()` in library code** (`crates/maidan-*/src/`).
  Tests may unwrap.
- **`thiserror` for library errors,** `anyhow` only at binary boundaries.
- **`tracing` for logging;** no `println!` in library code.
- **Path dependencies inside the workspace** stay `publish = false`; read the
  `cargo-deny` entry in [`docs/Decisions.md`](docs/Decisions.md) before
  changing that.
- **Two agent files, two audiences.** [`AGENTS.md`](AGENTS.md) is for an agent
  connecting *to* a running Maidan; this file is for working *on* the repo.
  Don't merge them.
- **Update the agent files in the same change.** If a PR adds a command, moves a
  contract or invalidates a gotcha, fix this file in that PR.

## What you must not do

- **Don't commit secrets.** `.env`, `*.pem`, `*.key` and `maidan.toml` are
  git-ignored; CI runs `trufflehog`.
- **Don't push to `main` or `dev`.** It is policy: branch protection does not
  apply to admins, so nothing technical stops you. The one exception is
  the `cut release` workflow's fast-forward of `main` to a tested `dev` commit.
- **Don't merge over a red required check** without the maintainer's explicit
  go-ahead for that PR.
- **Don't add backwards-compatibility shims.** Until the public 1.0 launch gate
  (not the historical `v1.0.0` tag), rename, delete and refactor freely; there
  is no compatibility promise (Open Work, F-54).
- **Don't bypass GPG signing** unless told to. No signing key is configured;
  tags through `v413.0.0` are annotated and unsigned.
- **Don't cut release tags by hand.** The `cut release` workflow is the only
  path, and dispatching it is the coordinator's call (the maintainer delegated
  tagging to it on 2026-10-23).

## When you are stuck

- The newest `docs/Retros/Cluster N.md` is the freshest record of the
  project's shape and tension points.
- Each crate's `src/lib.rs` (`src/main.rs` for `maidan-cli`) opens with a doc
  comment on its role and what is deferred.
- For a decision whose reason isn't obvious, check
  [`docs/Decisions.md`](docs/Decisions.md).
