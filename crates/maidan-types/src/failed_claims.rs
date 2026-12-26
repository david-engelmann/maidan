//! The limit on claims that fail in a row (Next 51).
//!
//! A task that kills its worker, or that every worker hands straight back,
//! used to go round the queue forever, and each round cost a run. After
//! [`MAX_FAILED_CLAIMS`] in a row it stops being offered and the server asks a
//! person, through one approval gate of kind
//! [`ApprovalGateKind::FailedClaims`](crate::ApprovalGateKind::FailedClaims).

/// How many claims of a task may fail in a row before a person decides whether
/// it is offered again. A claim fails when its lease lapses, when it is
/// released with nothing to show for it, or when it is declined as
/// `unworkable`.
pub const MAX_FAILED_CLAIMS: i64 = 5;

/// Why a declined or cancelled failed-claims gate keeps the task off the queue.
pub const FAILED_CLAIMS_HELD_REASON: &str =
    "A person declined to offer this task again after its claims kept failing, so it stays off the queue.";

/// Why an explicit claim or assignment is refused while such a task waits on a
/// person, or after one declined it.
pub const FAILED_CLAIMS_CLAIM_REFUSAL: &str =
    "this task's claims kept coming to nothing, and a person has not said to offer it again, so it cannot be claimed or assigned";

/// What a person reads when `failed` claims of a task in a row came to
/// nothing.
pub fn failed_claims_prompt(failed: i64) -> String {
    format!(
        "The last {failed} claims of this task came to nothing: each lapsed, was released with nothing to show, or was declined as unworkable. Accept to offer it to the queue again, or decline to keep it off."
    )
}
