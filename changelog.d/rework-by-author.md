### Rework by model, effort and kind of task

- **Added:** `GET /workspaces/{id}/usage-rework` charges each send-back, and
  what the review cost, to the model and effort of the claim whose work was
  read, by kind of task, repository and area. Reviews that cannot be charged
  are listed with the reason (no claim, no usage, several models, or a review
  task with no parent), so nothing in the window is left out. The answer names
  no agent.
