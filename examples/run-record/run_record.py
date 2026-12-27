#!/usr/bin/env python3
"""Keep what an agent did under a claim, without its secrets.

A workspace that turned run records on (`PUT /workspaces/{id}/run-records`)
keeps one transcript for each claim. A runner collects what its agent printed,
removes secrets here, on its own machine, and sends the rest. Import this, or
pipe a transcript in:

    my-agent 2>&1 | tee run.log
    python3 run_record.py --workspace W --thread T --lease L < run.log

MAIDAN_URL and MAIDAN_TOKEN come from the environment. Standard library only.

What is removed: the value of every environment variable whose name says it is
a secret, every value in the `.env` files of the directories it is given, and
anything shaped like a credential. What is not: a secret the runner was never
told about that looks like ordinary text. Terminal wrapping inside a secret
hides it too, so collect output that is not wrapped.
"""
from __future__ import annotations

import argparse
import base64
import json
import os
import re
import sys
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path
from typing import Iterable, Mapping

REMOVED = "[secret removed]"
# What the server keeps for one claim.
MAX_BYTES = 1024 * 1024
# The start of a run says what it was asked; the end says how it went.
HEAD_BYTES = MAX_BYTES // 4
TAIL_BYTES = MAX_BYTES // 2
CUT = "\n[{} bytes of the middle left out]\n"

SECRET_NAME = re.compile(
    r"token|secret|passw|passphrase|credential|cookie|private|dsn|webhook|(^|_)auth(_|$)|(^|_|api)key(_|$)|(^|_)pat(_|$)",
    re.IGNORECASE,
)
# Values too short or too plain to tell from ordinary words.
SHORTEST = 6
PLAIN = frozenset({"disabled", "enabled", "default", "localhost", "production", "development", "changeme"})

# Where a word starts. In a JSON line the letter of a \n is no part of the word
# after it.
START = r"(?:(?<![A-Za-z0-9])|(?<=\\[nrt]))"
KEY_BLOCK = r"-----BEGIN [^\n]{0,60}?PRIVATE KEY(?: BLOCK)?-----"
KEY_BLOCK_END = r"-----END [^\n]{0,60}?PRIVATE KEY(?: BLOCK)?-----"
# Each keeps its named groups `before` and `after`, and loses the rest. None
# may take longer than the text is long: an agent prints megabytes on one line.
# The server refuses a transcript that still holds a shape its own guard knows
# (crates/maidan-server/src/egress_guard.rs), so these cover all of those.
SHAPES = [re.compile(shape) for shape in (
    # A key cut off at either end of what was kept is still a key.
    rf"{KEY_BLOCK}[\s\S]*?(?:{KEY_BLOCK_END}|\Z)",
    rf"\A[A-Za-z0-9+/=\s\\n]*{KEY_BLOCK_END}",
    rf"{START}maid_[A-Za-z0-9_-]{{16,}}",
    r"gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,}",
    rf"{START}glpat-[A-Za-z0-9_-]{{16,}}",
    r"xox[a-z]-[A-Za-z0-9-]{10,}|xapp-[A-Za-z0-9-]{10,}",
    rf"{START}[srp]k[-_][A-Za-z0-9_-]{{16,}}",
    rf"{START}(?:AKIA|ASIA)[0-9A-Z]{{16}}(?![A-Za-z0-9])",
    rf"{START}AIza[0-9A-Za-z_-]{{30,}}",
    rf"{START}(?:npm|hf|lin_api|lin_oauth|dckr_pat|shpat)_[A-Za-z0-9_-]{{20,}}",
    rf"{START}pypi-[A-Za-z0-9_-]{{20,}}",
    rf"{START}eyJ[A-Za-z0-9_-]{{8,}}\.[A-Za-z0-9_-]{{8,}}\.[A-Za-z0-9_-]*",
    r"(?P<before>https://hooks\.slack\.com/[a-z]+/)[A-Za-z0-9/_-]{10,}",
    r"(?P<before>://[^\s:/@]{0,100}:)[^\s/@]{1,200}(?P<after>@)",
    r"(?i)(?P<before>\b(?:bearer|basic)\s+)[A-Za-z0-9._~+/=-]{12,}",
    # NAME=value and "name": "value", when the value looks made and not written.
    r"(?i)(?P<before>(?:token|secret|password|passwd|api[_-]?key|access[_-]?key|private[_-]?key)"
    r"[\"']?\s*[:=]\s*[\"']?)(?=[^\s\"']{0,200}[0-9])(?=[^\s\"']{0,200}[a-z])[A-Za-z0-9_\-+/=.~!@#$%^&*]{12,}",
)]
ESCAPES = re.compile(r"\x1b(?:\][^\x07\x1b]*(?:\x07|\x1b\\)|[@-Z\\-_]|\[[0-?]*[ -/]*[@-~])")
CONTROLS = re.compile(r"[\x00-\x08\x0b-\x1f\x7f]")


def secret_values(environ: Mapping[str, str], checkouts: Iterable[Path] = ()) -> set[str]:
    """The secrets a run can see: in its environment, and in the `.env` files
    at the top of each checkout, where every value counts."""
    found = {value for name, value in environ.items() if SECRET_NAME.search(name)}
    for value in environ.values():
        # A password inside a database URL.
        for part in re.findall(r"://[^\s:/@]*:([^\s/@]+)@", value):
            found |= {part, urllib.parse.unquote(part)}
    for checkout in checkouts:
        for file in sorted(checkout.glob(".env*")):
            try:
                lines = file.read_text(encoding="utf-8", errors="replace").splitlines() if file.is_file() else []
            except OSError:
                continue
            for line in lines:
                name, equals, value = line.strip().removeprefix("export ").partition("=")
                if equals and not name.startswith("#"):
                    found.add(value.strip().strip("\"'"))
    return {value.strip() for value in found
            if len(value.strip()) >= SHORTEST and value.strip().lower() not in PLAIN}


def spellings(value: str) -> set[str]:
    """A secret as a program may print it."""
    encoded = base64.b64encode(value.encode()).decode().rstrip("=")
    return {value, urllib.parse.quote(value, safe=""), json.dumps(value)[1:-1], encoded,
            encoded.replace("+", "-").replace("/", "_"), value.encode().hex()}


def redact(text: str, values: Iterable[str]) -> str:
    """`text` with `values`, and whatever looks like a credential, removed.
    Terminal colours go first: one in the middle would hide a secret."""
    text = CONTROLS.sub("", ESCAPES.sub("", text).replace("\r\n", "\n").replace("\r", "\n"))
    known = {spelled for value in values for spelled in spellings(value)}
    if known:
        # The longest first, so one that holds another goes whole.
        text = re.sub("|".join(map(re.escape, sorted(known, key=len, reverse=True))), REMOVED, text)
    for shape in SHAPES:
        def gone(found: re.Match[str]) -> str:
            groups = found.groupdict()
            return f"{groups.get('before') or ''}{REMOVED}{groups.get('after') or ''}"
        text = shape.sub(gone, text)
    return text


class Transcript:
    """What an agent printed, up to a size: the start of it and the end."""

    def __init__(self) -> None:
        self.head, self.tail, self.size = bytearray(), bytearray(), 0

    def feed(self, chunk: bytes) -> None:
        self.size += len(chunk)
        room = HEAD_BYTES - len(self.head)
        self.head += chunk[:room]
        self.tail += chunk[room:] if room > 0 else chunk
        if len(self.tail) > 2 * TAIL_BYTES:
            del self.tail[:-TAIL_BYTES]

    def text(self, values: Iterable[str]) -> str:
        """The transcript without secrets, small enough to send."""
        values = set(values)
        tail = self.tail[-TAIL_BYTES:]
        left_out = self.size - len(self.head) - len(tail)
        if left_out <= 0:
            return fit(redact((self.head + tail).decode(errors="replace"), values))
        # A secret cut in two is not one any more, so lose both broken lines.
        head = self.head[:self.head.rfind(b"\n") + 1]
        tail = tail[tail.find(b"\n") + 1:]
        left_out = self.size - len(head) - len(tail)
        return fit(redact(head.decode(errors="replace"), values) + CUT.format(left_out)
                   + redact(tail.decode(errors="replace"), values))


def fit(text: str) -> str:
    """A character that did not decode grows, so check the size once more."""
    raw = text.encode()
    return text if len(raw) <= MAX_BYTES else raw[-MAX_BYTES + 4:].decode(errors="ignore")


def main() -> int:
    parser = argparse.ArgumentParser(description="Keep a transcript for a claim, without its secrets.")
    parser.add_argument("--workspace", required=True)
    parser.add_argument("--thread", required=True)
    parser.add_argument("--lease", required=True)
    parser.add_argument("--checkout", type=Path, default=Path.cwd(), help="where the agent worked; its .env files are read")
    parser.add_argument("--print", action="store_true", help="print what would be sent, and send nothing")
    args = parser.parse_args()
    transcript = Transcript()
    while chunk := sys.stdin.buffer.read(65536):
        transcript.feed(chunk)
    text = transcript.text(secret_values(os.environ, [args.checkout]))
    if args.print:
        sys.stdout.write(text)
        return 0

    def call(method: str, path: str, body: object = None) -> dict:
        request = urllib.request.Request(
            os.environ["MAIDAN_URL"].rstrip("/") + path, method=method,
            data=None if body is None else json.dumps(body).encode(),
            headers={"Authorization": f"Bearer {os.environ['MAIDAN_TOKEN']}", "Content-Type": "application/json"})
        with urllib.request.urlopen(request, timeout=60) as answer:
            return json.loads(answer.read())

    try:
        if not call("GET", f"/workspaces/{args.workspace}/run-records")["enabled"]:
            print("this workspace keeps no run records; nothing sent", file=sys.stderr)
            return 0
        kept = call("POST", f"/threads/{args.thread}/claim/run-record",
                    {"claim_lease_id": args.lease, "transcript": text})
    except urllib.error.HTTPError as err:
        print(f"not kept: {err.code} {err.read()[:300].decode(errors='replace')}", file=sys.stderr)
        return 1
    print(json.dumps(kept))
    return 0


if __name__ == "__main__":
    sys.exit(main())
