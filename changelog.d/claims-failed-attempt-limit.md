### A task that keeps failing stops and asks a person

- **Added:** After five claims of a task in a row that came to nothing (the lease lapsed, the claim was released with no message and no result, or it was declined `unworkable`), `claim_next` offers it to nobody and a claim or assignment by name is refused. The server opens one approval gate of the new kind `failed_claims` and posts one operator alert. Accepting offers the task again with a full set of attempts; declining or cancelling parks it. As with a review-round cap, a worker's token can do neither. A task that killed its worker used to go round the queue forever, one run at a time.
- **Added:** Counter `maidan_tasks_failed_claims_total`.
