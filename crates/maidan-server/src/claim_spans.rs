//! Sends each ended claim to the trace collector as one span with its real
//! length (Next 64).
//!
//! The marks a thread's trace has (`maidan_observability::observe_event`) say
//! that a claim was taken and that it ended, and have no length of their own.
//! The database records every claim as it ends, so this reads the record
//! rather than the events: no way of ending a claim can be forgotten here, and
//! a claim taken on one replica and ended on another is still one span.
//!
//! Runs only where traces are exported (`OTLP_ENDPOINT`).

use std::time::Duration;

use maidan_observability::ClaimSpans;
use maidan_types::EndedClaim;

use crate::state::AppState;

/// How often ended claims are sent.
const TICK: Duration = Duration::from_secs(10);

/// Claims taken per store call.
const BATCH: i64 = 200;

/// Upper bound on claims sent in one tick; the rest go on the next one.
const MAX_PER_TICK: usize = 2_000;

/// Claims that ended longer ago than this are not sent, so an instance that
/// turns tracing on does not send its whole history.
const NEWEST: chrono::Duration = chrono::Duration::hours(24);

/// Hand every ended claim nobody has sent to `send`, up to [`MAX_PER_TICK`].
/// Returns how many there were.
pub async fn sweep_once(state: &AppState, send: impl Fn(&EndedClaim)) -> usize {
    let since = chrono::Utc::now() - NEWEST;
    let mut sent = 0;
    while sent < MAX_PER_TICK {
        let claims = match state.store.take_untraced_claims(since, BATCH).await {
            Ok(claims) => claims,
            Err(err) => {
                tracing::warn!(error = %err, "claim_spans.take_failed");
                break;
            }
        };
        claims.iter().for_each(&send);
        sent += claims.len();
        if claims.len() < BATCH as usize {
            break;
        }
    }
    sent
}

/// Send ended claims until the process stops.
pub async fn run(state: AppState, spans: ClaimSpans) {
    let _watched = crate::ops_alert::start_loop("claim_spans", TICK);
    loop {
        crate::ops_alert::guarded_tick("claim_spans", async {
            sweep_once(&state, |claim| spans.record(claim)).await;
        })
        .await;
        tokio::time::sleep(TICK).await;
    }
}
