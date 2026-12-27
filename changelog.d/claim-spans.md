### A trace shows how long each claim was held

- **Added:** each claim that ends is one trace span, `maidan.claim`, from when
  it was taken to when it ended, with how it ended and the moment work began. A
  thread's trace used to be marks with no length. The database records the
  claim as it is cleared, so a release, a lapse, a takeover, a hand-off, a close
  and a budget stop all leave one, and two replicas never send one twice.
- **Added:** a harness can hang its own spans under its claim. The span's id is
  worked out from the lease id before the span exists
  (`docs/Production.md`, "Traces and logs"). The seat runner sends it with its
  calls and sets `TRACEPARENT` for the harness it starts.
- **Changed:** every span names the thread `maidan.thread_id`, and the workspace
  and member `maidan.workspace_id` and `maidan.member_id`. A thread's own spans
  called them `thread_id`, `workspace_id` and `member_id`, so a search for one
  thread found half of it.
