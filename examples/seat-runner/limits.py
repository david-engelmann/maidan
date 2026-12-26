"""Read a spent plan or quota, and when it comes back, from what a harness
printed.

Each harness says it in its own words and none has an exit code for it. Only
the end of a run that failed is read: the same words earlier on, or in a run
that worked, are as likely to be the task talking about rate limits.
"""
from __future__ import annotations

import json
import re
from dataclasses import dataclass
from datetime import datetime, timedelta
from zoneinfo import ZoneInfo

# Lines from the end of the output that are read. A harness prints the error
# last, with at most a usage summary under it.
LAST_LINES = 15
# The furthest `until` Maidan takes.
MAX_WAIT_SECS = 31 * 86400
# A reset time this recently past is one that is just passing, not tomorrow's.
JUST_PASSED = timedelta(minutes=10)

SPENT = re.compile("|".join([
    # Codex (codex-rs/protocol/src/error.rs) and Claude Code.
    r"hit your (?:\S+ )?(?:usage |weekly |session |5-hour )?limit",
    r"hit your spend cap",
    r"out of (?:extra )?(?:usage|credits)",
    r"usage limit reached",
    r"limit reached\b.*\bresets?\b",
    # Gemini CLI (packages/core/src/utils/googleQuotaErrors.ts).
    r"exhausted your (?:daily quota|capacity)",
    r"quota (?:exceeded|exhausted)",
    r"insufficient_quota",
    r"rate[ _-]?limit(?:ed| exceeded| reached)",
    # Z.ai's error codes 1308 and 1310.
    r"limit exhausted",
]), re.IGNORECASE)

MONTHS = ("jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec")
DAYS = ("mon", "tue", "wed", "thu", "fri", "sat", "sun")
UNITS = {"d": 86400, "h": 3600, "m": 60, "s": 1}

EPOCH = re.compile(r"\|(\d{10})(?:\d{3})?\b")
INSTANT = re.compile(r"\b(\d{4}-\d{2}-\d{2}T\d{2}:\d{2}(?::\d{2}(?:\.\d+)?)?(?:Z|[+-]\d{2}:\d{2}))")
# "reset after 19h14m47s", "try again in 2 days 3 hours".
AFTER = re.compile(r"(?:again in|resets? (?:after|in)|retry after)\s+"
                   r"((?:\d+(?:\.\d+)?\s*(?:d|h|m|s)[a-z]*[\s,]*(?:and\s+)?)+)", re.IGNORECASE)
AMOUNT = re.compile(r"(\d+(?:\.\d+)?)\s*(d|h|m|s)", re.IGNORECASE)
# "resets 3pm (America/New_York)", "try again at 4:10 PM",
# "try again at Dec 28th, 2026 8:00 AM", "resets Mon 12:00am".
CLOCK = re.compile(
    r"(?:resets?|again)\s+(?:at\s+|on\s+)?"
    r"(?:(?P<day>mon|tue|wed|thu|fri|sat|sun)[a-z]*,?\s+(?:at\s+)?)?"
    r"(?:(?P<month>[a-z]{3})[a-z]*\.?\s+(?P<date>\d{1,2})(?:st|nd|rd|th)?,?\s+(?:(?P<year>\d{4}),?\s+)?(?:at\s+)?)?"
    r"(?P<hour>\d{1,2})(?::(?P<minute>\d{2}))?\s*(?P<half>am|pm)"
    r"(?:\s*\((?P<zone>[A-Za-z_]+(?:/[A-Za-z_+-]+)*)\))?", re.IGNORECASE)


@dataclass(frozen=True)
class Limit:
    # When the harness said it can work again, as epoch seconds.
    until: float | None
    # The harness's own line, for the operator's log.
    said: str


def spent_limit(output: str, failed: bool, now: float) -> Limit | None:
    """The limit that ended this run, or None. `failed` is whether the run
    ended badly: plain text from a run that worked is never read."""
    plain: list[str] = []
    rejected = None
    for line in (line.strip() for line in output.splitlines()):
        event = _event(line)
        if event is None:
            if line:
                plain.append(line)
            continue
        # Claude Code's stream. Its other events quote the task, so they are
        # not read; these two are its own.
        if event.get("type") == "rate_limit_event":
            info = event.get("rate_limit_info")
            info = info if isinstance(info, dict) else {}
            rejected = Limit(_bounded(info.get("resetsAt"), now), "rate_limit_event: rejected") \
                if info.get("status") == "rejected" else None
        elif event.get("type") == "result":
            said = event.get("result")
            if event.get("is_error") is not True:
                # The turn went on after the rejection (extra usage).
                rejected = None
            elif isinstance(said, str) and SPENT.search(said):
                return Limit(rejected.until if rejected and rejected.until else reset_time(said, now), said[:200])
    if rejected:
        return rejected
    if not failed:
        return None
    for line in reversed(plain[-LAST_LINES:]):
        if SPENT.search(line):
            return Limit(reset_time(line, now), line[:200])
    return None


def _event(line: str) -> dict | None:
    if not line.startswith("{"):
        return None
    try:
        event = json.loads(line)
    except ValueError:
        return None
    return event if isinstance(event, dict) and "type" in event else None


def _bounded(at: object, now: float) -> float | None:
    if isinstance(at, bool) or not isinstance(at, (int, float)):
        return None
    if at > 1e12:  # milliseconds
        at /= 1000
    return min(at, now + MAX_WAIT_SECS) if at > now else None


def reset_time(text: str, now: float) -> float | None:
    """When `text` says the limit resets, as epoch seconds, or None when it
    does not say. A clock time without a zone is this machine's, which is how
    every harness prints it. A date without a zone or am/pm is not read:
    Z.ai's is in its own server's time."""
    if m := EPOCH.search(text):
        return _bounded(int(m.group(1)), now)
    if m := INSTANT.search(text):
        return _bounded(datetime.fromisoformat(m.group(1)).timestamp(), now)
    if m := AFTER.search(text):
        secs = sum(float(n) * UNITS[unit.lower()] for n, unit in AMOUNT.findall(m.group(1)))
        return _bounded(now + secs, now)
    if m := CLOCK.search(text):
        try:
            return _bounded(_clock(m, now), now)
        except (ValueError, KeyError, OSError):  # no such date, month or zone
            return None
    return None


def _clock(m: re.Match[str], now: float) -> float:
    zone = ZoneInfo(m["zone"]) if m["zone"] else None
    here = datetime.fromtimestamp(now, zone) if zone else datetime.fromtimestamp(now).astimezone()
    hour = int(m["hour"]) % 12 + (12 if m["half"].lower() == "pm" else 0)
    # Naive arithmetic, then one conversion, so a night the clocks change
    # does not move the hour.
    at = here.replace(tzinfo=None, hour=hour, minute=int(m["minute"] or 0), second=0, microsecond=0)
    today = here.replace(tzinfo=None)

    def passed(when: datetime) -> bool:
        return when <= today - JUST_PASSED

    if m["month"]:
        at = at.replace(month=MONTHS.index(m["month"].lower()) + 1, day=int(m["date"]),
                        year=int(m["year"]) if m["year"] else at.year)
        if not m["year"] and passed(at):
            at = at.replace(year=at.year + 1)
    elif m["day"]:
        at += timedelta(days=(DAYS.index(m["day"].lower()) - at.weekday()) % 7)
        if passed(at):
            at += timedelta(days=7)
    elif passed(at):
        at += timedelta(days=1)
    instant = at.replace(tzinfo=zone) if zone else at
    # Just passed: a minute from now, not a day.
    return max(instant.timestamp(), now + 60) if not passed(at) else instant.timestamp()
