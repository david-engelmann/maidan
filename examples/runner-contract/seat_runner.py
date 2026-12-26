#!/usr/bin/env python3
"""The seat runner (examples/seat-runner) under the runner contract: its
config, written from what contract.py hands a runner."""
import json
import os
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent
env, state = os.environ, Path(os.environ["RUNNER_STATE_DIR"])
config = state / "seats.toml"
quoted = json.dumps  # a JSON string is a TOML string
config.write_text(f"""
seats = 1
idle_secs = 1
kill_grace_secs = 1

[maidan]
url = {quoted(env["MAIDAN_URL"])}
workspace_id = {quoted(env["MAIDAN_WORKSPACE"])}
lease_secs = {env["RUNNER_LEASE_SECS"]}

[harness]
name = "claude"
bin = {quoted(env["RUNNER_AGENT"])}
models = ["claude-sonnet-5"]
model = "claude-sonnet-5"
state_dir = {quoted(str(state / "runs"))}

[caps]
capped = {quoted(str(ROOT / "scripts" / "capped"))}
run_secs = 120
stall_secs = 0
run_mem_gb = 4
preflight_secs = 30
preflight_mem_gb = 1

[host]
max_load15 = 100000
min_free_gb = 0

[[repos]]
repo = {quoted(env["RUNNER_REPO"])}
checkout = {quoted(env["RUNNER_CHECKOUT"])}
preflight = [["git", "--version"]]
""")
runner = str(ROOT / "examples" / "seat-runner" / "seat_runner.py")
os.execv(sys.executable, [sys.executable, runner, "--config", str(config), "--once"])
