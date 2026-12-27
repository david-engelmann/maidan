"""What leaves a runner's machine: python3 -m unittest discover -s examples/run-record"""
import base64
import tempfile
import unittest
from pathlib import Path

import run_record
from run_record import REMOVED, Transcript, redact, secret_values

# Built from pieces, so no scanner takes this file for a leak.
SHAPED = {
    "maidan": "maid_" + "a1B2" * 8,
    "github": "ghp_" + "a1B2" * 9,
    "github fine-grained": "github_pat_" + "a1B2_" * 9,
    "slack": "xoxb-" + "1234567890-" * 2 + "abcdef",
    "anthropic": "sk-ant-" + "api03-a1B2" * 4,
    "aws": "AKIA" + "ABCD1234" * 2,
    "google": "AIza" + "a1B2c" * 7,
    "jwt": ".".join("eyJ" + "hbGciOiJIUzI1" for _ in range(2)) + ".c2lnbmF0dXJl",
}


class RedactTest(unittest.TestCase):
    def gone(self, text: str, secret: str, values=()) -> str:
        out = redact(text, values)
        self.assertNotIn(secret, out)
        self.assertIn(REMOVED, out)
        return out

    def test_a_credential_is_known_by_its_shape(self):
        for name, secret in SHAPED.items():
            with self.subTest(name):
                self.assertEqual(self.gone(f"a {secret} b", secret), f"a {REMOVED} b")
                self.assertEqual(self.gone(f"a\\n{secret}\\nb", secret), f"a\\n{REMOVED}\\nb")

    def test_a_secret_the_runner_holds_goes_however_it_is_spelled(self):
        secret = 'plain words+/"quoted"'
        for spelled in run_record.spellings(secret):
            with self.subTest(spelled):
                self.gone(f"x{spelled}y", spelled, [secret])
        basic = base64.b64encode(b"user:" + secret.encode()).decode()
        self.gone(f"Authorization: Basic {basic}", basic)

    def test_a_secret_said_with_its_name_goes_and_the_name_stays(self):
        for line in ("DB_PASSWORD=hunter2hunter2", '"api_key": "abc123abc123"', "client-secret: 'abc123abc123'"):
            out = self.gone(line, "2hunter2" if "hunter" in line else "abc123abc123")
            self.assertTrue(out.startswith(line[:8]), out)
        out = self.gone("postgres://app:p4ss@db/app", "p4ss")
        self.assertEqual(out, f"postgres://app:{REMOVED}@db/app")

    def test_colour_and_carriage_returns_hide_nothing(self):
        secret = SHAPED["github"]
        self.gone(f"\x1b[32m{secret[:9]}\x1b[0m{secret[9:]}", secret)
        self.gone(f"{secret[:9]}\x00{secret[9:]}", secret)

    def test_a_private_key_goes_whole_and_cut(self):
        body = "MIIEow" + "a1B2c3D4" * 8
        begin, end = ("-----{} RSA PRIVATE KEY-----".format(w) for w in ("BEGIN", "END"))
        for text in (f"{begin}\n{body}\n{end}\nafter", f"before\n{begin}\n{body}", f"{body}\n{end}\nafter"):
            self.gone(text, body)

    def test_code_and_prose_stay(self):
        text = ("let token = read_token(path)?;\npub password: Option<String>,\nauth: AuthContext\n"
                "secret_name: maidan\ncommit 0123456789abcdef0123456789abcdef01234567\n"
                "see https://example.com:8080/a?b=c and git@github.com:o/r.git\n")
        self.assertEqual(redact(text, []), text)

    def test_which_values_are_secret(self):
        with tempfile.TemporaryDirectory() as checkout:
            Path(checkout, ".env.local").write_text("# note=commented-out\nexport ODD='from the file'\nDEBUG=1\n")
            found = secret_values({
                "OPENROUTER_API_KEY": "key-value", "MAIDAN_TOKEN": "token-value", "PATH": "/usr/bin",
                "PWD": "/home/me", "KEYBOARD": "qwerty", "AUTHOR": "someone", "SHORT_KEY": "abc",
                "DATABASE_URL": "postgres://app:s%40crets@db/app",
            }, [Path(checkout)])
        self.assertEqual(found, {"key-value", "token-value", "s%40crets", "s@crets", "from the file"})


class TranscriptTest(unittest.TestCase):
    def feed(self, raw: bytes, step: int) -> Transcript:
        transcript = Transcript()
        for at in range(0, len(raw), step):
            transcript.feed(raw[at:at + step])
        return transcript

    def test_a_short_one_is_sent_whole(self):
        self.assertEqual(self.feed(b"one\ntwo\n", 3).text([]), "one\ntwo\n")

    def test_a_long_one_keeps_its_start_and_its_end(self):
        raw = b"".join(b"line %07d\n" % n for n in range(200_000))
        for step in (999, 65536, len(raw)):
            text = self.feed(raw, step).text([])
            self.assertLessEqual(len(text.encode()), run_record.MAX_BYTES)
            self.assertTrue(text.startswith("line 0000000\n"))
            self.assertTrue(text.endswith("line 0199999\n"))
            self.assertRegex(text, r"\n\[\d+ bytes of the middle left out\]\nline ")

    def test_a_secret_across_a_cut_leaves_no_half(self):
        secret = "0123456789-the-secret-9876543210"
        for cut in range(0, len(secret), 5):
            for edge in (run_record.HEAD_BYTES, None):
                pad = b"x" * 99 + b"\n"
                line = b"key " + secret.encode() + b"\n"
                if edge:
                    start = pad * (edge // 100 + 1)
                    raw = start[:edge - cut - 5] + b"\n" + line + pad * 20_000
                else:
                    raw = pad * 20_000 + line + (pad * 9_000)[-(run_record.TAIL_BYTES - cut - 1):]
                text = self.feed(raw, 7777).text([secret])
                for size in (len(secret), 8):
                    self.assertNotIn(secret[:size], text)
                    self.assertNotIn(secret[-size:], text)

    def test_bytes_that_are_not_text_still_fit(self):
        text = self.feed(b"\xff" * run_record.MAX_BYTES, 4096).text([])
        self.assertLessEqual(len(text.encode()), run_record.MAX_BYTES)


if __name__ == "__main__":
    unittest.main()
