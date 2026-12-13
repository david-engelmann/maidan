### Pre-review: a reviewed verdict without a `check` says why no status posted

- **Fixed:** a review result with `status: reviewed` and a verdict but no `check` posted no `pre-review` status and recorded nothing, so the head was left without a status and with no trace of why. Its GitHub delivery row now carries `pre_review_check_missing: the reviewed <verdict> names no check so no status was posted`. A result that is not a review, or has no verdict, still asks for nothing and records nothing.
