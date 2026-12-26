#!/usr/bin/env python3
"""A scripted coding agent, for a runner that starts one (`RUNNER_AGENT`).

It does what Maidan's claimant runbook tells an agent to do inside a run the
runner has already claimed: read the task, work, ask a person or hand the work
over, and report what it used. It takes the thread and lease from its prompt,
as an agent would, and the token from `MAIDAN_TOKEN`.
"""
from __future__ import annotations

import json
import os
import re
import sys
import time
import urllib.request
import uuid
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import script  # noqa: E402

UUID = r"[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}"


def call(method: str, url: str, body: object = None, token: str | None = None) -> object:
    req = urllib.request.Request(url, method=method, data=None if body is None else json.dumps(body).encode())
    req.add_header("Content-Type", "application/json")
    if token:
        req.add_header("Authorization", f"Bearer {token}")
    with urllib.request.urlopen(req, timeout=30) as resp:
        text = resp.read()
    return json.loads(text) if text else None


def main() -> int:
    prompt = " ".join(sys.argv[1:])
    thread = re.search(rf"thread_id `({UUID})`", prompt)[1]
    lease = re.search(rf"claim_lease_id `({UUID})`", prompt)[1]
    model = os.environ["RUNNER_MODEL_URL"]
    api = lambda method, path, body=None: call(  # noqa: E731
        method, os.environ["MAIDAN_URL"] + path, body, os.environ["MAIDAN_TOKEN"])

    def read() -> dict:
        """The task's question, once its answer has been taken in."""
        pack = api("GET", f"/threads/{thread}/context")
        question = pack.get("question") or {}
        if question.get("answer") and not question["answer"].get("received_at"):
            api("PUT", f"/threads/{thread}/status",
                {"status": "working", "note": "Going on with the answer.", "answer_received": question["id"]})
        call("POST", f"{model}/told", pack)
        return question

    read()
    for step in call("GET", f"{model}/steps"):
        if step == "write":
            Path(script.FILE).write_text("done by the scripted agent\n")
        elif step.startswith("work"):
            time.sleep(float(step.split()[1]))
        elif step.startswith("leak"):
            print("\n".join(f"{name}={value}" for name, value in os.environ.items()))
            print(step.split()[1], script.KEPT, sep="\n", flush=True)
        elif step == "quota":
            report(api, thread, lease)
            print(script.QUOTA_SAID, file=sys.stderr)
            return 1
        elif step == "ask":
            api("PUT", f"/threads/{thread}/status", {
                "status": "needs_input", "note": script.QUESTION,
                "question": {"why_now": script.WHY_NOW, "options": script.OPTIONS}})
            # The runner keeps the claim while the agent waits.
            while not read().get("answer"):
                time.sleep(0.5)
        elif step == "finish":
            api("PUT", f"/threads/{thread}/result", {
                "result": {"status": "done", "summary": "Adds work.txt."}, "claim_lease_id": lease})
            report(api, thread, lease)
            api("POST", f"/threads/{thread}", {"action": "start_review"})
    return 0


def report(api, thread: str, lease: str) -> None:
    api("POST", f"/threads/{thread}/usage", {
        "usage_report_id": str(uuid.uuid4()), "claim_lease_id": lease, "model": "example/scripted",
        "tokens": {"input": 100, "output": 10, "cache_read": 0, "cache_write_5m": 0, "cache_write_1h": 0},
        "usd_micros": 0, "turns": 1,
        "price_snapshot": {f"{k}_usd_micros_per_million": 0
                           for k in ("input", "output", "cache_read", "cache_write_5m", "cache_write_1h")},
        "evidence": {"provider": "example", "harness": "scripted"}})


if __name__ == "__main__":
    sys.exit(main())
