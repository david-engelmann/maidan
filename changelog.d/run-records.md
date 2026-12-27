### A task keeps what its agents did

- **Added:** a workspace can keep a transcript of every run
  (`PUT /workspaces/{id}/run-records`, off by default). A runner sends it with
  `POST /threads/{id}/claim/run-record`, and `GET /threads/{id}/runs` lists a
  task's claims with how each ended and its transcript. The console shows them
  under "Result and evidence".
- **Added:** the seat runner and the OpenRouter claimant send one, and
  `examples/run-record/run_record.py` does it for any other harness. Secrets are
  removed before anything leaves the machine, and the server refuses a
  transcript that still holds a credential it can recognize.
