#!/usr/bin/env bash
# Run the Kani proofs. The nightly workflow's kani job runs this too, after
# the official Kani action has installed the verifier; the proofs are not on
# the per-PR required checks.
#
#   cargo install --locked kani-verifier
#   export KANI_HOME="${KANI_HOME:-$HOME/.kani}"
#   cargo kani setup
#   scripts/kani-proofs.sh
#
# First a proof that is false on purpose (scripts/fixtures/planted), which Kani
# must fail. Then each crate's, and the number Kani verified must be the number
# of `#[kani::proof]` in its source: a harness Kani never saw proves nothing.
#
# The harnesses are #[cfg(kani)] and are absent from a normal build. See
# docs/Kani.md.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"

if ! command -v cargo-kani >/dev/null 2>&1; then
  echo "cargo-kani is not on PATH. Install with: cargo install --locked kani-verifier" >&2
  exit 1
fi

export KANI_HOME="${KANI_HOME:-$HOME/.kani}"
log="$(mktemp)"
trap 'rm -f "$log"' EXIT

echo "== a proof that is false on purpose =="
# Kani also exits nonzero when the verifier itself breaks, so the assertion it
# failed has to be the planted one.
if (cd scripts/fixtures/planted && cargo kani --output-format terse) >"$log" 2>&1 ||
  ! grep -q 'Verification failed for - proofs::planted_fault' "$log" ||
  ! grep -F 'Failed Checks: assertion failed: n < u8::MAX' "$log"; then
  cat "$log"
  echo "::error title=kani::Kani did not fail the planted proof, so its verdict on the others means nothing"
  exit 1
fi
echo "Kani failed it, as it should."

total=0
prove() {
  local crate="$1" what="$2" written verified
  echo "== $crate ($what) =="
  cargo kani -p "$crate" --output-format terse 2>&1 | tee "$log"
  written="$(grep -rhc '^ *#\[kani::proof\]' "crates/$crate/src" | awk '{ n += $1 } END { print n + 0 }')"
  verified="$(sed -n 's/^Complete - \([0-9]*\) successfully verified harnesses, 0 failures.*/\1/p' "$log")"
  if [[ "$written" == 0 || "${verified:-0}" != "$written" ]]; then
    echo "::error title=kani $crate::$written proofs are written and Kani verified ${verified:-none}"
    exit 1
  fi
  total=$((total + verified))
}
prove maidan-types "cursor arithmetic"
prove maidan-auth "capability containment"

echo "Kani: the planted proof failed, and $total proofs hold for every input in their bounds." |
  tee -a "${GITHUB_STEP_SUMMARY:-/dev/null}"
