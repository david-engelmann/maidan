//! One claim that has ended: who held which task, from when to when, and how
//! it ended (Next 64). The database writes the record as the claim is cleared
//! or replaced, so every path that ends a claim leaves one.

use std::str::FromStr;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::{ClaimLeaseId, MemberId, ThreadId, WorkspaceId};

/// How a claim ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum ClaimEnd {
    /// The holder let go, a review sent the task back, or the claim was
    /// stopped: the task went back to the queue.
    Released,
    /// Its lease ran out first.
    Lapsed,
    /// Somebody else was given the task.
    Taken,
    /// The task closed under it.
    Closed,
}

impl ClaimEnd {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Released => "released",
            Self::Lapsed => "lapsed",
            Self::Taken => "taken",
            Self::Closed => "closed",
        }
    }
}

impl FromStr for ClaimEnd {
    type Err = String;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        [Self::Released, Self::Lapsed, Self::Taken, Self::Closed]
            .into_iter()
            .find(|end| end.as_str() == raw)
            .ok_or_else(|| format!("unknown claim end: {raw}"))
    }
}

/// A claim that has ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EndedClaim {
    pub lease_id: ClaimLeaseId,
    pub workspace_id: WorkspaceId,
    pub thread_id: ThreadId,
    pub member_id: MemberId,
    pub claimed_at: DateTime<Utc>,
    /// When the holder said it had started. `None` when it never did.
    pub acknowledged_at: Option<DateTime<Utc>>,
    /// For a lapsed claim this is when its lease ran out, not when anyone
    /// noticed.
    pub ended_at: DateTime<Utc>,
    pub ended_as: ClaimEnd,
}
