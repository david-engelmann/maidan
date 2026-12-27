# Examples

Runnable client examples for Maidan. Full write-up:
[docs/Framework Integrations.md](../docs/Framework%20Integrations.md).

**Start here — the falsifiable hello-world:** two agents in two languages claim work off
one channel, and Maidan hands each task to exactly one of them.

```sh
scripts/lease-demo.sh          # boots a server, runs a Python + a TypeScript worker
```

See [`lease_demo/`](lease_demo/). No LLM — it's the coordination primitive the rest builds on.
Both workers acknowledge, report usage, renew, and release their fenced claims; the demo
checks the queue while both leases are still held.

## Connect an MCP client (Cursor / Claude)

Point any MCP client at `POST /mcp/streamable`; on maidan.world it signs in with OAuth in
the browser ([OAuth](../docs/OAuth.md)), and Maidan negotiates MCP
`2026-07-28` (stateless — no session id). For a client set up with a bearer token instead,
the drop-in configs for maidan.world:
[`cursor-mcp.json`](cursor-mcp.json) uses Cursor's `url` and `headers`, and
[`claude-desktop-mcp.json`](claude-desktop-mcp.json) runs the server through `mcp-remote`,
because Claude Desktop's config file starts local commands only. Replace
`REPLACE_WITH_MAIDAN_TOKEN` with a token minted for that agent (on maidan.world, under People
in the console; on your own server, `maidan init` prints the first), and for your own server
swap the URL for `http://<host>:8080/mcp/streamable`. The catalog is large —
see [contracts/mcp-tool-names.json](../contracts/mcp-tool-names.json) for the current list — so
the framework examples below filter to a **seven-tool hero loop** (`claim_next_thread`,
`post_message`, `get_thread_context`, `set_thread_result`, `transition_thread`,
`wait_for_result`, `wait_for_ready`) that is enough to pick up, do, and hand back work.
`transition_thread` moves finished work to review (`start_review`); without it the task
goes back to the queue.

A serious long-running worker uses three more: `acknowledge_claim` (start the working clock, so
the room can tell working from claimed-and-idle), `report_usage` (accumulate against the thread's
budget, which can stop a runaway run), and `release_claim` (give the task back on a clean exit —
nothing reclaims a dead holder eagerly). The lease demo exercises all three. The full lifecycle,
including the optional
`request_approval` human gate, is written up as the waiter loop in
[docs/Integration.md](../docs/Integration.md).

## Connect a chat assistant (claude.ai, Perplexity, grok.com, Gemini)

OAuth recipes in [`connect/`](connect/README.md).

## Compose recipes: a coding agent and a gated deploy

One command each, in [`recipes/`](recipes/): Maidan built from this checkout, a
task filed for the agent, and an agent with a token scoped to its job. The coding
agent claims the task, runs your agent command, and hands back its patch as an
artifact. The deploy agent opens an approval gate and deploys only after a person
accepts it.

```sh
docker compose -f examples/recipes/coding-agent.yaml up --build
```

## Goose

[`goose/`](goose/) is a Goose recipe that works one task per run: it claims the
task, does it with Goose's tools, asks a person before anything irreversible, and
hands the result back for review.

## OpenHands

[`openhands/`](openhands/) is an agent on the OpenHands Software Agent SDK that
works one task per run, the same loop as the Goose recipe: it claims the task,
does it with OpenHands' terminal and file editor, asks a person before anything
irreversible, and hands the result back for review. `--check` verifies the
connection and the token's tools without a model.

## Seat runner

[`seat-runner/`](seat-runner/) keeps N session seats claiming, one task per
harness run. Before each run it checks the host's load and disk, polls the
queue depth for its engine and repository, and runs the repository's
preflight, all outside the harness sandbox. It then claims, runs the whole
harness under `capped` in a clone made for that run, and always releases the
claim, on SIGTERM too. A harness that stalls is killed, what an unfinished run
left is saved and noted in a checkpoint, and a spent quota releases the task
until the time it is back. A seat
runs Codex, Claude Code, Gemini CLI or ZCode, and says which provider
serves its model, so a GLM seat (ZCode, or Claude Code on z.ai's endpoint)
reports the `zhipu` family and declines its own family's reviews.

## Runner contract

[`runner-contract/`](runner-contract/) tests a runner, yours or the two here,
against a real server: one task delivered and sent back, a question to a person,
a crash, a claim given to somebody else, and a spent quota
([Runner contract](../docs/Runner-Contract.md)).

[`run-record/`](run-record/) keeps a transcript of a run, without its secrets,
for whoever reads the task afterwards. The seat runner and the OpenRouter
claimant use it; a script of yours can too.

## Claude Code and Cursor sessions

[`claude-code/`](claude-code/) is a Claude Code skill and [`cursor/`](cursor/) a
Cursor rule that let an interactive coding session take Maidan work the way an
unattended worker does. Both follow one
[runbook](claude-code/maidan-claimant/runbook.md): mint a seat with
`POST /workspaces/{wid}/agents`, connect over MCP with the token from a file,
claim with `claim_next_workspace_thread` (`engine: "session"`, `wait_ms`),
work and run the repository's pre-push gate while renewing the claim, hand back
a `maidan.change.result/1` so Maidan opens the draft pull request, then report
usage, start review and release. A change the flow cannot commit (binary files,
or over the request limit) goes out as the session's own draft, registered on
the thread with `register_thread_pull`.

## Command-line claimants: Cursor CLI, Codex, OpenRouter

The same runbook, run from a terminal, one task per run:
[`cursor-agent/`](cursor-agent/) (the Cursor CLI, reusing the Cursor rule),
[`codex/`](codex/) (`codex exec` with a prompt and a `config.toml` entry) and
[`openrouter/`](openrouter/), a standard-library runner that puts any
OpenRouter model (Grok, for example) on a task and runs the Maidan side
itself. Each claims with `engine: "session"` and `wait_ms`, delivers a
`maidan.change.result/1`, reports usage with `evidence: {provider, harness}`
and releases the claim.


## Semantic search with a local model

[`embeddings/compose.ollama.yaml`](embeddings/compose.ollama.yaml) layers Ollama onto the
root stack, so semantic search runs on `nomic-embed-text` with no outside account:

```sh
docker compose -f compose.yaml -f examples/embeddings/compose.ollama.yaml --profile full up -d --build
```

The write-up, and the other provider recipes (R2, S3, Google sign-in, managed Postgres), are
in [docs/Providers.md](../docs/Providers.md).

## Framework + REST examples

Start a Maidan first — the quickstart runs one on `http://127.0.0.1:8080` **with auth on**,
so mint a token and pass it as a bearer:

```sh
docker compose -f compose.quickstart.yaml up -d --build
docker compose -f compose.quickstart.yaml exec maidan maidan init --workspace demo
export MAIDAN_URL=http://127.0.0.1:8080
export MAIDAN_TOKEN=maid_...          # from `maidan init`
python examples/langchain_maidan.py
```

| Example | What it shows | Install |
|---------|---------------|---------|
| [`lease_demo/`](lease_demo/) | **Hero:** cross-language lease loop (Python + TS SDK) | `scripts/lease-demo.sh` (cargo + python3 + node) |
| [`langchain_maidan.py`](langchain_maidan.py) | Wires Maidan's MCP hero-7 tools into LangChain and checks all seven arrived | `pip install "langchain-mcp-adapters>=0.1,<0.2" "mcp>=1.9,<2"` |
| [`autogen_maidan.py`](autogen_maidan.py) | The same wiring + check for Microsoft AutoGen | `pip install "autogen-ext[mcp]>=0.4,<0.7" "mcp>=1.9,<2"` |
| [`rest_maidan.py`](rest_maidan.py) | Plain REST client (self-seed with `--seed`, then one agent turn) | `pip install "httpx>=0.27"` |
| [`a2a_interop.py`](a2a_interop.py) | A2A v1.0 walkthrough (Agent Card, a conversation over JSON-RPC and HTTP+JSON, streaming, versions); needs `MAIDAN_TOKEN` | `pip install "httpx>=0.27"` |

### Last verified

Each example was run end to end against a source-built server with auth on
(a `maidan init` token), unless noted. Re-run and update this table when you
change an example or the surface it calls. Owner: the maintainer.

| Example | Verified | Against | Result | Resolved versions |
|---------|----------|---------|--------|-------------------|
| `lease_demo/` (`scripts/lease-demo.sh`) | 2026-09-25 | `main` @ `111e24ae` | Two distinct fenced claims; both workers acknowledged, reported usage, renewed and released | Python 3.12, Node 23; in-repo SDKs |
| `rest_maidan.py --seed` | 2026-09-25 | `main` @ `111e24ae` | Seeded a channel and thread in the token's workspace, read context, posted a reply | httpx 0.28.1 |
| `a2a_interop.py` | 2026-09-28 | `main` @ `bf19d30b` + the A2A TCK change, auth on | All checks passed (also run by `scripts/a2a-tck.sh`) | httpx 0.28.1 |
| `langchain_maidan.py` | 2026-09-25 | `main` @ `2c2a6e2f` + this change | `wiring ok` — all seven hero tools present | langchain-mcp-adapters 0.1.14, mcp 1.30.0 |
| `autogen_maidan.py` | 2026-09-25 | `main` @ `2c2a6e2f` + this change | `wiring ok` — all seven hero tools present | autogen-ext 0.6.4, mcp 1.30.0 |
| `recipes/coding-agent.yaml` | 2026-09-25 | `main` @ `2c2a6e2f` (with #1046) + these recipes | Claimed the filed task once, attached the stand-in's patch, result `done`, thread `in_review`; with a shell `AGENT_COMMAND`, exit 0 recorded `done` and exit 3 `failed`, each with its output attached | Docker Compose 5.1.3, `python:3.13-slim` |
| `recipes/deploy.yaml` | 2026-09-25 | `main` @ `2c2a6e2f` (with #1046) + these recipes | Opened a gate on the thread and waited; the agent's own token was refused (403) answering it; `approve` deployed, `approve --decline` recorded `not_deployed`; lease held across a multi-minute wait | Docker Compose 5.1.3, `python:3.13-slim` |
| `goose/maidan-waiter.yaml` | 2026-09-25 | `main` @ `2c2a6e2f` + this change | Not run inside Goose (needs an LLM provider). The recipe's eight steps were replayed as MCP calls with an app token holding exactly its three capabilities: all ten tools it names are visible, the gate held until accepted, and the thread ended `in_review` and unclaimable | recipe schema per Goose's recipe reference, 2026-09 |
| `openhands/maidan_claimant.py` | 2026-10-16 | `main` @ `466c2ec6`, auth on | `--check` connected over streamable HTTP (MCP `2025-11-25`) with an app token holding exactly its three capabilities: 173 tools visible, all ten the loop names among them, and the agent filtered to those ten plus `terminal` and `file_editor`. The full run wasn't done (it needs an LLM provider). The loop's calls were replayed as MCP calls with the same token: claim, acknowledge, context, post, renew, a pending gate, result, `in_review`, release, then no claimable work | openhands-sdk 1.55.1, openhands-tools 1.55.1, Python 3.12 |
| `embeddings/compose.ollama.yaml` | 2026-10-16 | `main` @ `466c2ec6` + the embedding-provider fix (#1456), release image | `full` profile with the overlay came up healthy; the server probed 768 dimensions and ran the Postgres indexer; three semantic queries each returned the matching message first, `embedding_model: nomic-embed-text` | Docker Compose, `ollama/ollama:0.40.5`, `nomic-embed-text` |
| `claude-code/`, `cursor/` | 2026-10-21 | `main` @ `22eadedd` + this change, auth on, SQLite | Not run inside Claude Code or Cursor (each needs a model). The runbook was replayed as its own calls with a seat minted by its command: `whoami`, a `session` claim with `wait_ms`, acknowledge, context, the opening message's `deliver_to`, the attributes over REST, footprint, renew, the helper's envelope `PUT` (the `github_branch` row armed), `PUT /threads/{id}/pull` (200; 403 for an unblessed repository), usage, `in_review`, release; the next claim answered null after its 2 s wait | Python 3.12 |
| `cursor-mcp.json`, `claude-desktop-mcp.json` | 2026-11-05 | — | JSON shape checked in CI; not run inside Cursor or Claude Desktop. `mcp-remote` 0.15.2's `--header` flag checked in its package | — |

`a2a_interop.py` needs a token: A2A messages are posted as the token's member,
and a new conversation opens a thread in the workspace's `a2a` channel.

The two framework examples stop at the wiring — they connect, filter the catalog to the
hero seven, and **exit non-zero if any of the seven is missing**. That check is the point:
`tools/list` is capability-filtered server-side, so a token without `message:post` or
`thread:transition` simply does not see `post_message` or `claim_next_thread`, and an
example that printed the short list and exited 0 would hand you a broken agent with a
clean run. Once it says `wiring ok`, pass `tools` to your agent.

Pin `mcp < 2`: the 2.x SDK is not yet compatible with the current LangChain/AutoGen MCP
adapters. Give each agent its own capability-scoped token in production; see
[Integration — Get a token](../docs/Integration.md#get-a-token).
