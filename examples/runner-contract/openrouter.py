#!/usr/bin/env python3
"""The OpenRouter claimant (examples/openrouter) under the runner contract. It
shares no code with the seat runner: it speaks MCP, not REST, and calls the
model itself."""
import os
import sys
from pathlib import Path

env = os.environ
claimant = Path(__file__).resolve().parent.parent / "openrouter" / "claimant.py"
env["OPENROUTER_BASE_URL"], env["OPENROUTER_API_KEY"] = env["RUNNER_MODEL_URL"], "none"
os.execv(sys.executable, [
    sys.executable, str(claimant), "--model", env["RUNNER_MODEL"], "--repo", env["RUNNER_REPO"], "--base", "main",
    "--repo-dir", env["RUNNER_CHECKOUT"], "--gate", "true", "--lease-secs", env["RUNNER_LEASE_SECS"],
    "--wait-ms", "0"])
