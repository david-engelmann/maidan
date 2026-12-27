#!/usr/bin/env python3
"""Run the store's hot-path benchmarks and hold each to a ceiling.

A ceiling is far above the usual time, because a shared runner is noisy: it
catches a read that lost its index or began to run a query per row, not a few
per cent. First the check is handed two results it must refuse, one that is
too slow and one with nothing in it. A benchmark with no ceiling, or a ceiling
whose benchmark did not run, is a failure too.

    python3 scripts/nightly-bench.py

Standard library only.
"""

import json
import os
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
MS = 1_000_000  # nanoseconds
CEILINGS = {"sqlite_list_members_32": 10 * MS}


def problems(measured: dict, ceilings: dict) -> list:
    found = [f"{name} has no ceiling" for name in sorted(measured.keys() - ceilings.keys())]
    for name, ceiling in sorted(ceilings.items()):
        if name not in measured:
            found.append(f"{name} did not run")
        elif measured[name] > ceiling:
            found.append(f"{name} took {measured[name] / MS:.3f} ms, over its ceiling of {ceiling / MS:g} ms")
    return found


def run() -> dict:
    """Each benchmark's mean time in nanoseconds, as criterion wrote it."""
    with tempfile.TemporaryDirectory() as home:
        # A home of its own, so an older run's numbers cannot stand in.
        subprocess.run(["cargo", "bench", "-p", "maidan-store", "--bench", "store_hot", "--", "--noplot"], cwd=ROOT, env={**os.environ, "CRITERION_HOME": home}, check=True)
        return {path.parts[-3]: json.loads(path.read_text())["mean"]["point_estimate"] for path in Path(home).glob("*/new/estimates.json")}


def main() -> int:
    slow = {name: ceiling + 1 for name, ceiling in CEILINGS.items()}
    if len(problems(slow, CEILINGS)) != len(CEILINGS) or len(problems({}, CEILINGS)) != len(CEILINGS):
        print("::error title=bench::the check passed a planted slow run or an empty one")
        return 1
    measured = run()
    lines = ["### Benchmarks", "", "A planted slow run and an empty one were refused first.", "", "| benchmark | mean | ceiling |", "|---|---|---|"]
    lines += [f"| {name} | {ns / MS:.3f} ms | {CEILINGS.get(name, 0) / MS:g} ms |" for name, ns in sorted(measured.items())]
    print("\n".join(lines))
    if summary := os.environ.get("GITHUB_STEP_SUMMARY"):
        with open(summary, "a", encoding="utf-8") as out:
            out.write("\n".join(lines) + "\n")
    found = problems(measured, CEILINGS)
    for line in found:
        print(f"::error title=bench::{line}")
    return 1 if found else 0


if __name__ == "__main__":
    sys.exit(main())
