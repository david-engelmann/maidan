### Every answer from a decision model is kept

- **Added:** `GET /threads/{id}/land-gate/advice` and `GET /workspaces/{id}/land-gate/advice` list the answers decision models gave: provider, model, the ten answers, the color, who asked, and the commit the hand-off stood at. Each comes with what followed: the review and land-gate verdicts, how the checks on that commit stood, and whether it merged and was reverted. Answers used to live in memory for fifteen minutes, so nobody could check afterwards whether the advice had been right.
- **Added:** A workspace export carries them (`land_gate_advice`). Erasing the task or the workspace removes them.
- **Changed:** An advice answer has an `id`. `POST /threads/{id}/land-gate/advice` and `advise_land_gate` are no longer classed as read-only, because they now store the answer.
