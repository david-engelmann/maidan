### A worker leaves a checkpoint for whoever takes its task next

- **Added:** `checkpoint_claim` (`POST /threads/{id}/claim/checkpoint`): the
  claim holder's short note of what is done, what remains, the next step, and
  the branch and commit it pushed. It outlives the claim. The next claim
  answer, `GET /threads/{id}` and the live context pack carry it as
  `checkpoint`, marked as the writer's own words and not evidence. Work that a
  lapsed lease used to lose goes on from there.
- **Changed:** writing a checkpoint is progress, as posting a message is: it
  moves the board's progress clock, and a release after one is not an empty
  release.
