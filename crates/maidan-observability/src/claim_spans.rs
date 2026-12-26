//! One span for each claim that has ended, with the length it really had.
//!
//! A `tracing` span starts when it is made, and a claim is known only once it
//! is over, often on another replica than the one that made it. So these are
//! built with the OpenTelemetry API, from the record of the claim
//! ([`maidan_types::EndedClaim`]).

use maidan_types::EndedClaim;

/// Sends the span of a claim that has ended. [`crate::Guard::claim_spans`]
/// gives one out when traces are exported.
#[derive(Clone)]
pub struct ClaimSpans {
    #[cfg(feature = "otel")]
    tracer: opentelemetry_sdk::trace::SdkTracer,
}

#[cfg(feature = "otel")]
mod otel {
    use std::cell::Cell;
    use std::time::SystemTime;

    use maidan_types::TraceContext;
    use opentelemetry::trace::{
        Span as _, SpanContext, SpanId, TraceContextExt, TraceFlags, TraceId, TraceState,
        Tracer as _, TracerProvider as _,
    };
    use opentelemetry::{Context, KeyValue};
    use opentelemetry_sdk::trace::{IdGenerator, RandomIdGenerator, SdkTracerProvider};

    use super::{ClaimSpans, EndedClaim};
    use crate::thread_trace::{claim_trace, thread_trace};

    thread_local! {
        /// The span id the next span built on this thread takes.
        static CHOSEN: Cell<Option<SpanId>> = const { Cell::new(None) };
    }

    /// Random ids, except for a claim's span: whatever ran under the claim
    /// already named that span as its parent, so it must have the id
    /// [`claim_trace`] gives. The SDK takes a span's id from nowhere else.
    #[derive(Debug, Default)]
    pub(crate) struct ClaimSpanIds(RandomIdGenerator);

    impl IdGenerator for ClaimSpanIds {
        fn new_trace_id(&self) -> TraceId {
            self.0.new_trace_id()
        }

        fn new_span_id(&self) -> SpanId {
            CHOSEN.take().unwrap_or_else(|| self.0.new_span_id())
        }
    }

    fn remote(trace: &TraceContext) -> Context {
        Context::new().with_remote_span_context(SpanContext::new(
            TraceId::from_bytes(*trace.trace_id()),
            SpanId::from_bytes(*trace.span_id()),
            TraceFlags::SAMPLED,
            true,
            TraceState::default(),
        ))
    }

    impl ClaimSpans {
        /// `provider` must have been built with [`ClaimSpanIds`].
        pub(crate) fn new(provider: &SdkTracerProvider) -> Self {
            Self {
                tracer: provider.tracer("maidan"),
            }
        }

        /// Send `claim`'s span: under its thread's trace, from when it was
        /// taken to when it ended, with the moment work started as an event.
        pub fn record(&self, claim: &EndedClaim) {
            let trace = claim_trace(claim.thread_id, claim.lease_id);
            CHOSEN.set(Some(SpanId::from_bytes(*trace.span_id())));
            let mut span = self
                .tracer
                .span_builder("maidan.claim")
                .with_start_time(SystemTime::from(claim.claimed_at))
                .with_attributes([
                    KeyValue::new("maidan.thread_id", claim.thread_id.to_string()),
                    KeyValue::new("maidan.workspace_id", claim.workspace_id.to_string()),
                    KeyValue::new("maidan.member_id", claim.member_id.to_string()),
                    KeyValue::new("outcome", claim.ended_as.as_str()),
                ])
                .start_with_context(&self.tracer, &remote(&thread_trace(claim.thread_id)));
            // Nothing took it when the provider has shut down, and the next
            // span on this thread must not.
            CHOSEN.set(None);
            if let Some(at) = claim.acknowledged_at {
                span.add_event_with_timestamp("acknowledged", SystemTime::from(at), Vec::new());
            }
            span.end_with_timestamp(SystemTime::from(claim.ended_at));
        }
    }
}

#[cfg(feature = "otel")]
pub(crate) use otel::ClaimSpanIds;

#[cfg(not(feature = "otel"))]
impl ClaimSpans {
    /// Nothing is exported in a build without the `otel` feature.
    pub fn record(&self, _claim: &EndedClaim) {}
}

#[cfg(all(test, feature = "otel"))]
mod tests {
    use std::time::Duration;

    use chrono::{DateTime, Utc};
    use maidan_types::{ClaimEnd, ClaimLeaseId, MemberId, ThreadId, WorkspaceId};
    use opentelemetry::trace::{Tracer as _, TracerProvider as _};
    use opentelemetry_sdk::trace::{InMemorySpanExporter, SdkTracerProvider, SpanData};

    use super::*;
    use crate::thread_trace::{claim_trace, thread_trace, SPAN_ATTRIBUTE_KEYS};

    fn recorded(run: impl FnOnce(&SdkTracerProvider)) -> Vec<SpanData> {
        let exporter = InMemorySpanExporter::default();
        let provider = SdkTracerProvider::builder()
            .with_simple_exporter(exporter.clone())
            .with_id_generator(ClaimSpanIds::default())
            .build();
        run(&provider);
        exporter.get_finished_spans().expect("spans")
    }

    fn at(secs: i64) -> DateTime<Utc> {
        DateTime::from_timestamp(1_800_000_000 + secs, 0).expect("in range")
    }

    fn claim() -> EndedClaim {
        EndedClaim {
            lease_id: ClaimLeaseId::new(),
            workspace_id: WorkspaceId::new(),
            thread_id: ThreadId::new(),
            member_id: MemberId::new(),
            claimed_at: at(0),
            acknowledged_at: Some(at(4)),
            ended_at: at(1_830),
            ended_as: ClaimEnd::Lapsed,
        }
    }

    #[test]
    fn a_claims_span_is_as_long_as_the_claim_and_sits_in_its_threads_trace() {
        let claim = claim();
        let spans = recorded(|provider| ClaimSpans::new(provider).record(&claim));
        let [span] = &spans[..] else {
            panic!("one claim is one span: {spans:?}");
        };
        assert_eq!(span.name, "maidan.claim");
        assert_eq!(
            span.end_time
                .duration_since(span.start_time)
                .expect("forward"),
            Duration::from_secs(1_830)
        );
        let trace = claim_trace(claim.thread_id, claim.lease_id);
        assert_eq!(span.span_context.trace_id().to_bytes(), *trace.trace_id());
        assert_eq!(span.span_context.span_id().to_bytes(), *trace.span_id());
        assert_eq!(
            span.parent_span_id.to_bytes(),
            *thread_trace(claim.thread_id).span_id()
        );
        let started = &span.events.events[0];
        assert_eq!(started.name, "acknowledged");
        assert_eq!(
            started
                .timestamp
                .duration_since(span.start_time)
                .expect("forward"),
            Duration::from_secs(4)
        );
        for attribute in &span.attributes {
            assert!(
                SPAN_ATTRIBUTE_KEYS.contains(&attribute.key.as_str()),
                "span attribute `{}` is not on the allowlist",
                attribute.key
            );
        }
        assert!(span
            .attributes
            .iter()
            .any(|kv| kv.key.as_str() == "outcome" && kv.value.as_str() == "lapsed"));
        assert!(
            !format!("{span:?}").contains(&claim.lease_id.0.to_string()),
            "the lease id is a fencing token"
        );
    }

    #[test]
    fn only_the_claims_own_span_takes_the_claims_id() {
        let claim = claim();
        let spans = recorded(|provider| {
            ClaimSpans::new(provider).record(&claim);
            drop(provider.tracer("maidan").start("something else"));
        });
        let ids: Vec<_> = spans.iter().map(|s| s.span_context.span_id()).collect();
        assert_eq!(ids.len(), 2);
        assert_ne!(ids[0], ids[1]);
    }

    #[test]
    fn a_claim_sent_after_shutdown_leaves_its_id_to_nobody() {
        let after = recorded(|provider| {
            let closed = SdkTracerProvider::builder()
                .with_id_generator(ClaimSpanIds::default())
                .build();
            let spans = ClaimSpans::new(&closed);
            closed.shutdown().expect("shutdown");
            let claim = claim();
            spans.record(&claim);
            drop(provider.tracer("maidan").start("next"));
        });
        assert_eq!(after.len(), 1);
        assert_eq!(after[0].name, "next");
    }
}
