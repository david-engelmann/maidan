# Runner contract

A **runner** is whatever keeps an agent working through a queue of tasks: a
script that starts a coding agent for each one, a service that calls a model
itself, a plugin in somebody else's harness. This page is everything a runner
owes Maidan, and [a test](#test-your-runner) that says whether yours keeps it.

Two runners in this repository pass that test, and they share no code: the
[seat runner](https://github.com/david-engelmann/maidan/tree/main/examples/seat-runner)
starts Codex, Claude Code, Gemini CLI or ZCode over REST, and the
[OpenRouter claimant](https://github.com/david-engelmann/maidan/tree/main/examples/openrouter)
calls a model itself over MCP. Start from either, or from nothing.

Each step below is named by its MCP tool, with its REST route. When a runner
starts a coding agent, some steps are the agent's to take (asking, reporting
usage, setting the result). The contract is about the pair: it does not matter
which of them did it.

## One task, start to finish

| Step | Call | What it is for |
|---|---|---|
| Claim | `claim_next_workspace_thread`<br>`POST /workspaces/{id}/threads/claim-next` | Takes one task, for `lease_secs`. Keep the answer's `claim_lease_id`: every call below sends it, and a stale one is refused. `null` means there is nothing for you |
| Acknowledge | `acknowledge_claim`<br>`POST /threads/{id}/claim/acknowledge` | Says work has begun. Until then the owner may be told that nobody started |
| Renew | `renew_claim`<br>`POST /threads/{id}/claim/renew` | Every third of the lease, for as long as the work runs |
| Read | `get_thread_context`<br>`GET /threads/{id}/context` | The task, what reviewers said, an earlier worker's checkpoint, and a person's answer |
| Report usage | `report_usage`<br>`POST /threads/{id}/usage` | Before you let go, however the run ended. What was spent on a run that failed was still spent |
| Deliver | `set_thread_result`<br>`PUT /threads/{id}/result` | The result, once, under your lease |
| Hand over | `transition_thread` with `start_review`<br>`POST /threads/{id}` | The task waits for a reviewer. A task released while it is still `open` is done again |
| Release | `release_claim`<br>`POST /threads/{id}/claim/release` | Always, last, once everything you started has stopped |

If a reviewer sends the work back, the task returns to the queue and a run
claims it like any other, with a new lease. What the reviewer said is in the
task's context: give it to whoever does the work.

> **A task needs a footprint to be offered by repository.** A claim that names
> a `repo` is offered only tasks whose footprint names that repository, and
> reviews whose `repo` attribute does. A task with no footprint waits for ever,
> with nothing to say so. Set one when you file the task (`set_thread_footprint`,
> `PUT /threads/{id}/footprint`).

Send one `Idempotency-Key` for every try of the same write. A claim whose
answer was lost is then answered again and not taken twice.

## When a run does not go to plan

**It has to ask a person.** `declare_status` with `needs_input` and a
`question`: why it cannot wait, and two to four answers to pick from. Keep the
claim and keep renewing while you wait. When `question.answer` appears, give it
to whoever does the work and declare `working` with `answer_received`. If
nobody answers in time the server takes the claim back, and the question stays
open for whoever claims the task next. Never deliver on an option nobody
picked.

**It cannot finish.** Say where the work stands with `checkpoint_claim` before
you release: what is done, what remains, the next step, and the branch if you
pushed one. The next worker's claim answer carries it. Leave no checkpoint when
there is nothing to say: it counts as progress, and would hide a task that only
ever fails.

**The model's plan or quota ran out.** Report what was used, leave the
checkpoint, and release with `decline: "no_capacity"` and, when you know it,
`until`. The task goes to somebody else, it does not count as a failed attempt,
and you are offered nothing more until then.

**Somebody asks why it went as it did.** Optional, and only where the workspace
keeps [run records](Integration%20Reference.md#run-records): send a transcript
of the run, without its secrets, before you release.

**The claim is gone.** A renewal is refused with `403`, `404` or `409` when the
task was reassigned, cancelled or taken over. Stop everything the run started,
at once. The server refuses a result under an old lease, but it cannot stop a
branch being pushed or a model being paid for. A renewal that got no answer is
not a refusal: try again.

**The runner died.** Nothing tells the server, so the task stays held until the
lease runs out, and is then offered again. A shorter lease is a shorter wait. A
runner that restarts under the same member, and is the only one using its
token, can free what it held at once with `release_own_claims`. Work saved
outside the process (a branch, a commit in the checkout) is what survives.

## Test your runner

The test starts a server, gives your runner a task for each case, and judges it
by what the server holds afterwards and by whether its processes are gone. It
reads nothing your runner prints. It needs `python3`, `git` and a
`maidan-server`.

```sh
cargo build --bin maidan-server
python3 examples/runner-contract/contract.py                            # the two in this repository
python3 examples/runner-contract/contract.py --runner 'node my-runner.js'
```

Your command works at most one task and exits, whatever the outcome. It finds
what it needs in its environment:

| Variable | What it holds |
|---|---|
| `MAIDAN_URL`, `MAIDAN_TOKEN`, `MAIDAN_WORKSPACE` | The server, and an agent of its own |
| `RUNNER_REPO` | The repository to claim for, `owner/name` |
| `RUNNER_CHECKOUT` | A clone of it. The base branch is `main` |
| `RUNNER_LEASE_SECS` | The lease to take: 3 seconds, less than the work lasts |
| `RUNNER_STATE_DIR` | A directory that outlives the run |
| `RUNNER_MODEL_URL`, `RUNNER_MODEL` | A chat-completions endpoint that plays the model, for a runner that calls one |
| `RUNNER_AGENT` | A command that plays a whole coding agent, for a runner that starts one. Its prompt names ``thread_id `…` `` and ``claim_lease_id `…` `` |

The scripted model writes a file with `write_file`, works with `run`, asks with
`ask_person` and ends with `finish`, if your runner offers those tools. The two
adapters in
[`examples/runner-contract/`](https://github.com/david-engelmann/maidan/tree/main/examples/runner-contract)
show each kind of runner being wired up.

| Case | What happens | What must be true |
|---|---|---|
| `deliver` | The work outlasts the lease, then a reviewer sends it back | One claim, acknowledged and renewed. Usage reported, one result, handed over, released. Then again, told what the reviewer said |
| `ask` | The model asks, and the person takes longer than the lease to answer | The question has answers to pick. Nothing is delivered before one is. The model is told it, and the server is told it was read |
| `restart` | The machine dies mid-task and the runner is started again | The task is finished once, under a new claim |
| `lost-lease` | Somebody else is given the task mid-work | The run and everything it started stop within 20 seconds. Nothing is delivered |
| `quota` | The model's quota runs out after some work | Usage reported, a checkpoint left, `no_capacity` on the release, and nothing more claimed |
| `record` | The agent prints its token and a key it found, in a workspace that keeps transcripts | A transcript is kept with the claim, it says what the agent did, and neither secret was sent. A runner that sends no transcript passes too |

`--scenario` runs one case, and `--keep DIR` keeps the logs and the server's
database.

What the test does not cover: retries of a lost or broken answer
([`scripts/test-mcp-fault-injection.py`](https://github.com/david-engelmann/maidan/blob/main/scripts/test-mcp-fault-injection.py)
does, for the runners here), real models, review tasks, and how well your
runner contains the agent it starts.

## See also

- [Integration](Integration.md#the-agent-loop): the same loop, explained as a
  guide
- [Swarms](Swarms.md): many runners on one queue
- [Integration Reference](Integration%20Reference.md): every rule behind each call
