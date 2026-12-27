### A runner can be tested against the contract

- **Added:** [`docs/Runner-Contract.md`](docs/Runner-Contract.md) says what a
  program that keeps an agent claiming owes Maidan, and
  `examples/runner-contract/contract.py` tests one against a real server: work
  delivered and sent back, a question to a person, a crash, a claim given to
  somebody else, and a spent quota. Give it your own with `--runner`. CI runs it
  for the seat runner and the OpenRouter claimant.
- **Added:** the OpenRouter claimant asks a person a question with answers to
  pick and waits for one (`ask_person`), and takes any chat-completions endpoint
  (`OPENROUTER_BASE_URL`).
- **Fixed:** the seat runner and the OpenRouter claimant stop at once when their
  claim is gone while the task is still to do. Both used to work on for somebody
  else's task until they were done.
- **Fixed:** an OpenRouter claimant that cannot finish reports what it spent,
  keeps its work and leaves a checkpoint; one whose quota is spent releases the
  task with `no_capacity`, so the task is not marked as failing.
