#!/usr/bin/env python3
"""A claim is one span with its real length, and a harness's work hangs under it.

    otlp-claim-trace.py URL -- COMMAND THAT PRINTS THE COLLECTOR'S LOG

Takes a task on a running server, acknowledges and releases it the way a
harness that joins the trace does (`traceparent` naming the claim's span), then
reads what the collector received until both spans are there. The admin token is
read from MAIDAN_DEV_ADMIN_TOKEN. Part of scripts/otlp-smoke.sh.
"""
import datetime
import hashlib
import json
import os
import re
import subprocess
import sys
import time
import urllib.request
import uuid

HELD_SECS = 3
WAIT_SECS = 60

url, dashes, *read_log = sys.argv[1:]
if dashes != "--" or not read_log:
    sys.exit(__doc__)


def call(method: str, path: str, body: object = None, trace: str = "") -> dict:
    req = urllib.request.Request(url + path, method=method,
                                 data=None if body is None else json.dumps(body).encode(),
                                 headers={"Authorization": f"Bearer {os.environ['MAIDAN_DEV_ADMIN_TOKEN']}",
                                          "Content-Type": "application/json",
                                          **({"traceparent": trace} if trace else {})})
    with urllib.request.urlopen(req, timeout=30) as res:
        text = res.read()
    return json.loads(text) if text else {}


def when(field: str) -> float:
    """`2026-12-26 00:01:02.123456789 +0000 UTC`, as the debug exporter prints."""
    day, clock = field.split()[:2]
    whole, _, fraction = clock.partition(".")
    at = datetime.datetime.fromisoformat(f"{day}T{whole}+00:00").timestamp()
    return at + float(f"0.{fraction or 0}")


def spans(log: str) -> list[dict[str, str]]:
    found = []
    for block in log.split("Span #")[1:]:
        fields = re.findall(r"^[^\n]*?(Trace ID|Parent ID|ID|Name|Start time|End time) +: ?([^\n]*)$", block, re.M)
        # The first of each: a later block in the same span repeats some names.
        found.append({name: value.strip() for name, value in reversed(fields)})
    return found


workspace = call("GET", "/me")["workspace_id"]
channel = call("POST", f"/workspaces/{workspace}/channels", {"name": f"otlp-{uuid.uuid4().hex[:8]}"})["id"]
thread = call("POST", f"/channels/{channel}/threads", {"title": "a task to trace"})["id"]
lease = call("POST", f"/threads/{thread}/assignee/claim", {})["thread"]["claim_lease_id"]
trace_id = uuid.UUID(thread).hex
span_id = hashlib.sha256(uuid.UUID(lease).bytes).hexdigest()[:16]
harness = f"00-{trace_id}-{span_id}-01"
call("POST", f"/threads/{thread}/claim/acknowledge", {"claim_lease_id": lease}, harness)
time.sleep(HELD_SECS)
call("POST", f"/threads/{thread}/claim/release", {"claim_lease_id": lease}, harness)

deadline = time.monotonic() + WAIT_SECS
while True:
    log = subprocess.run(read_log, capture_output=True, text=True, check=True).stdout
    trace = [s for s in spans(log) if s.get("Trace ID") == trace_id]
    claims = [s for s in trace if s.get("ID") == span_id]
    under = [s for s in trace if s.get("Parent ID") == span_id]
    if claims and under:
        break
    if time.monotonic() > deadline:
        sys.exit(f"::error::after {WAIT_SECS} s the collector has {len(claims)} span(s) for the claim "
                 f"and {len(under)} under it; the thread's trace holds {trace}")
    time.sleep(2)

(claim,) = claims
held = when(claim["End time"]) - when(claim["Start time"])
problems = []
if claim["Name"] != "maidan.claim":
    problems.append(f"the claim's span is named {claim['Name']}")
if claim["Parent ID"] != trace_id[16:]:
    problems.append(f"the claim's span hangs under {claim['Parent ID']}, not its thread")
if not HELD_SECS <= held < HELD_SECS + 30:
    problems.append(f"the claim was held {HELD_SECS} s and its span is {held:.1f} s long")
if problems:
    sys.exit("::error::" + "; ".join(problems))
print(f"ok: a claim held {HELD_SECS} s is one span of {held:.1f} s, with {len(under)} span(s) of its harness under it")
