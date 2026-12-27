#!/usr/bin/env bash
# OTLP end-to-end smoke.
#
# Brings up postgres + an OpenTelemetry Collector + a maidan-server configured
# to push OTLP traces *and* metrics (OTLP_ENDPOINT + OTLP_METRICS=1), drives a
# little HTTP traffic, then asserts the collector actually received both signals
# from our service. This proves the export wiring works against a
# real collector — not just the in-process metrics_push unit test.
set -euo pipefail

cd "$(dirname "$0")/.."

PORT="${MAIDAN_OTLP_PORT:-8082}"
SERVICE="maidan-otlp-smoke"
COMPOSE=(docker compose --profile otlp)
# The admin maidan-otlp seeds (MAIDAN_DEV_ADMIN_TOKEN in compose.yaml), so the
# traffic below includes authenticated requests, not only public probes.
DEV_ADMIN_TOKEN="${MAIDAN_DEV_ADMIN_TOKEN:-maidan-dev-admin-token-local-stacks-only}"

cleanup() { "${COMPOSE[@]}" down -v >/dev/null 2>&1 || true; }
trap cleanup EXIT

"${COMPOSE[@]}" up -d

# Wait for the server to come up.
ready=
for _ in $(seq 1 60); do
  if curl -sf "http://localhost:${PORT}/health" >/tmp/otlp-health.json 2>/dev/null; then
    ready=1
    break
  fi
  sleep 2
done
if [[ -z "${ready}" ]]; then
  echo "::error::maidan-otlp /health timed out after 120s"
  "${COMPOSE[@]}" logs maidan-otlp || true
  exit 1
fi

# The token must resolve: a 401 here means the seed did not run, and the
# authenticated traffic below would prove nothing.
if ! curl -sf -H "Authorization: Bearer ${DEV_ADMIN_TOKEN}" \
  "http://localhost:${PORT}/me" >/dev/null; then
  echo "::error::the dev admin token does not resolve on maidan-otlp"
  "${COMPOSE[@]}" logs maidan-otlp || true
  exit 1
fi

# Drive traffic so per-request `http_request` spans + request metrics are emitted.
for _ in $(seq 1 20); do
  curl -sf "http://localhost:${PORT}/health" >/dev/null 2>&1 || true
  curl -sf "http://localhost:${PORT}/metrics" >/dev/null 2>&1 || true
  curl -sf -H "Authorization: Bearer ${DEV_ADMIN_TOKEN}" \
    "http://localhost:${PORT}/me" >/dev/null 2>&1 || true
done

# One claim, taken, worked under and released: its span and the harness's calls
# must reach the collector as one trace. Waits for them itself, up to a minute.
export MAIDAN_DEV_ADMIN_TOKEN="${DEV_ADMIN_TOKEN}"
if ! python3 scripts/otlp-claim-trace.py "http://localhost:${PORT}" -- \
  "${COMPOSE[@]}" logs otel-collector; then
  "${COMPOSE[@]}" logs maidan-otlp | tail -n 50 || true
  exit 1
fi

# Metrics push interval is 2s; the trace batch processor flushes ~5s. Give margin.
sleep 12

logs="$("${COMPOSE[@]}" logs otel-collector 2>&1)"

fail=0
assert() { # <grep-pattern> <human description>
  if grep -qF -- "$1" <<<"${logs}"; then
    echo "ok: $2"
  else
    echo "::error::collector did not receive: $2 (looked for '$1')"
    fail=1
  fi
}

# service.name proves our server's telemetry reached the collector; ResourceSpans
# / ResourceMetrics prove each pipeline fired; http_request proves real per-request
# trace instrumentation is exported (not just startup spans).
assert "${SERVICE}" "resource service.name=${SERVICE}"
assert "ResourceSpans" "a traces batch"
assert "ResourceMetrics" "a metrics batch"
assert "http_request" "the per-request 'http_request' span"

# No span or metric attribute may carry prompt, diff, rendered result or body
# text (Later O): the debug exporter prints each attribute as "-> key: ...".
leaked="$(grep -E -- '-> (prompt|diff|rendered|body|content)(\.[a-z_]+)?: ' <<<"${logs}" | head -5 || true)"
if [[ -n "${leaked}" ]]; then
  echo "::error::telemetry carries a text attribute it must not: ${leaked}"
  fail=1
else
  echo "ok: no prompt, diff, rendered or body attribute in the exported telemetry"
fi

if [[ "${fail}" -ne 0 ]]; then
  echo "=== otel-collector logs (tail) ==="
  tail -n 100 <<<"${logs}"
  exit 1
fi

echo "OTLP end-to-end smoke passed: traces + metrics delivered to the collector"
