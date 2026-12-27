"""What each harness prints when its plan or quota is spent."""
import json
import os
import sys
import time
import unittest
from datetime import datetime, timezone
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))

from limits import MAX_WAIT_SECS, reset_time, spent_limit  # noqa: E402

NOW = datetime(2026, 12, 25, 20, 0, tzinfo=timezone.utc).timestamp()  # 3 PM in New York, a Friday


def utc(*when: int) -> float:
    return datetime(*when, tzinfo=timezone.utc).timestamp()


class LimitsTest(unittest.TestCase):
    def setUp(self) -> None:
        before = os.environ.get("TZ")
        os.environ["TZ"] = "America/New_York"
        time.tzset()

        def restore() -> None:
            os.environ.pop("TZ") if before is None else os.environ.__setitem__("TZ", before)
            time.tzset()

        self.addCleanup(restore)

    def test_each_harness_says_when_it_comes_back(self):
        cases = {
            "codex, today": (
                "ERROR: You’ve hit your usage limit. Upgrade to Pro (https://chatgpt.com/explore/pro), visit "
                "https://chatgpt.com/settings/usage to purchase more credits or try again at 4:10 PM.",
                utc(2026, 12, 25, 21, 10)),
            "codex, another day": (
                "You've hit your usage limit. Try again at Dec 28th, 2026 8:00 AM.", utc(2026, 12, 28, 13)),
            "claude, a zone": (
                "You've hit your weekly limit · resets 11am (UTC)", utc(2026, 12, 26, 11)),
            "claude, a date": (
                "You've hit your limit · resets Jan 2, 8am (America/New_York)", utc(2027, 1, 2, 13)),
            "claude, a weekday": ("You've hit your session limit · resets Mon 12:00am", utc(2026, 12, 28, 5)),
            "claude, extra usage": (
                "You're out of extra usage · resets 6:40pm (America/New_York)", utc(2026, 12, 25, 23, 40)),
            "claude, an epoch": (f"Claude AI usage limit reached|{int(NOW) + 7200}", NOW + 7200),
            "gemini, a duration": (
                "You have exhausted your capacity on this model. Your quota will reset after 19h14m47s.",
                NOW + 19 * 3600 + 14 * 60 + 47),
            "words": ("rate limit exceeded, try again in 2 days 3 hours", NOW + 51 * 3600),
            "an instant": ("Quota exceeded. Resets 2026-12-26T01:00:00Z", utc(2026, 12, 26, 1)),
        }
        for name, (line, until) in cases.items():
            with self.subTest(name):
                limit = spent_limit(f"working\n{line}\ntokens used: 12\n", True, NOW)
                self.assertIsNotNone(limit)
                self.assertEqual(limit.until, until)

    def test_a_limit_without_a_time_is_still_a_limit(self):
        for line in ("You’ve hit your usage limit. Try again later.",
                     "Your workspace is out of credits. Add credits to continue.",
                     "You have exhausted your daily quota on this model.",
                     # Z.ai's date carries no zone, and it is not this machine's.
                     "Weekly/Monthly Limit Exhausted. Your limit will reset at 2026-12-28 15:00:00"):
            with self.subTest(line):
                limit = spent_limit(line, True, NOW)
                self.assertIsNotNone(limit)
                self.assertIsNone(limit.until)

    def test_words_about_limits_in_a_run_that_worked_or_earlier_on_are_not_a_limit(self):
        said = "The bug: when the API answers 'usage limit reached' the client loops."
        self.assertIsNone(spent_limit(said, False, NOW), "the run worked")
        self.assertIsNone(spent_limit("\n".join([said, *["a line of work"] * 20, "error: build failed"]), True, NOW),
                          "it failed for another reason, long after")
        self.assertIsNone(spent_limit("error: linking failed", True, NOW))

    def test_claudes_stream_is_read_from_its_own_events_only(self):
        rejected = {"type": "rate_limit_event",
                    "rate_limit_info": {"status": "rejected", "resetsAt": int(NOW) + 3600}}
        allowed = {"type": "rate_limit_event", "rate_limit_info": {"status": "allowed_warning", "resetsAt": 1}}
        ended = {"type": "result", "is_error": True, "result": "You've hit your weekly limit · resets 11am (UTC)"}
        quoted = {"type": "assistant", "message": {"content": "You've hit your usage limit. Try again at 4:10 PM."}}
        worked = {"type": "result", "is_error": False, "result": "Handled 'usage limit reached' in the client."}

        def stream(*events):
            return "\n".join(json.dumps(e) for e in events)

        # The event's own time wins over the words', and Claude Code has
        # exited 0 on a limit, so the exit code is not asked.
        self.assertEqual(spent_limit(stream(allowed, rejected, ended), False, NOW).until, NOW + 3600)
        self.assertEqual(spent_limit(stream(ended), False, NOW).until, utc(2026, 12, 26, 11))
        self.assertEqual(spent_limit(stream(rejected), True, NOW).until, NOW + 3600)
        self.assertIsNone(spent_limit(stream(quoted, allowed), True, NOW), "the task's words, not a limit")
        self.assertIsNone(spent_limit(stream(rejected, worked), False, NOW), "it went on, on extra usage")

    def test_a_time_just_past_is_a_minute_away_and_a_far_one_is_bounded(self):
        self.assertEqual(reset_time("resets 2:55pm", NOW), NOW + 60)
        self.assertEqual(reset_time("resets 2pm", NOW), utc(2026, 12, 26, 19), "an hour past is tomorrow's")
        self.assertEqual(reset_time("try again in 90 days", NOW), NOW + MAX_WAIT_SECS)
        for nonsense in ("resets Feb 31, 8am", "resets 3pm (Mars/Olympus)", "resets Xyz 3, 8am", "resets soon"):
            with self.subTest(nonsense):
                self.assertIsNone(reset_time(nonsense, NOW))


if __name__ == "__main__":
    unittest.main()
