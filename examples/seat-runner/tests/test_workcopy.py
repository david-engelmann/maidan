"""A claim's working copy, and what a run leaves in it."""
import json
import os
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))

import workcopy  # noqa: E402

THREAD = "11111111-1111-1111-1111-111111111111"


def git(where: Path, *args: str, check: bool = True) -> str:
    done = subprocess.run(["git", "-C", str(where), *args], capture_output=True, text=True)
    if check and done.returncode:
        raise AssertionError(f"git {args}: {done.stderr}")
    return done.stdout.strip()


class WorkCopyTest(unittest.TestCase):
    def setUp(self) -> None:
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.tmp = Path(tmp.name).resolve()
        # No setting of whoever runs the tests.
        for var, value in {"GIT_CONFIG_GLOBAL": "/dev/null", "GIT_CONFIG_NOSYSTEM": "1"}.items():
            self.addCleanup(os.environ.__setitem__ if var in os.environ else os.environ.pop, var,
                            os.environ.get(var))
            os.environ[var] = value
        self.origin = self.tmp / "origin.git"
        subprocess.run(["git", "init", "-q", "--bare", "-b", "main", str(self.origin)], check=True)
        self.checkout = self.tmp / "checkout"
        subprocess.run(["git", "clone", "-q", str(self.origin), str(self.checkout)], check=True, capture_output=True)
        git(self.checkout, "config", "user.name", "Owner")
        git(self.checkout, "config", "user.email", "owner@example.com")
        git(self.checkout, "checkout", "-q", "-B", "main")
        (self.checkout / "app.txt").write_text("one\n")
        (self.checkout / ".gitignore").write_text("build/\n")
        self.commit(self.checkout, "first")
        git(self.checkout, "push", "-q", "-u", "origin", "main")
        git(self.checkout, "remote", "set-head", "origin", "main")
        self.copies = workcopy.WorkCopies(self.tmp / "state" / "copies", {
            **os.environ, "GIT_CONFIG_GLOBAL": "/dev/null"})
        # `WorkCopies` drops the caller's GIT_ variables; these two stay out
        # of the way of whoever runs the tests.
        self.copies.env |= {"GIT_CONFIG_GLOBAL": "/dev/null", "GIT_CONFIG_NOSYSTEM": "1"}

    def commit(self, where: Path, message: str) -> str:
        git(where, "add", "-A")
        git(where, "commit", "-q", "-m", message)
        return git(where, "rev-parse", "HEAD")

    def make(self, base: str = "") -> workcopy.Copy:
        copy = self.copies.make(self.checkout, base)
        self.copies.hand_over(copy, THREAD)
        return copy

    def refs(self) -> list[str]:
        return git(self.checkout, "for-each-ref", "--format=%(refname)", "refs/maidan-seat").split()

    def test_a_copy_starts_clean_from_the_remotes_newest_default_branch(self):
        other = self.tmp / "other"
        subprocess.run(["git", "clone", "-q", str(self.origin), str(other)], check=True)
        git(other, "config", "user.name", "Other")
        git(other, "config", "user.email", "other@example.com")
        (other / "app.txt").write_text("two\n")
        newest = self.commit(other, "second")
        git(other, "push", "-q", "origin", "main")
        # The owner is in the middle of something, on a branch of their own.
        git(self.checkout, "checkout", "-q", "-b", "mine")
        (self.checkout / "app.txt").write_text("half done\n")

        copy = self.make()
        self.assertEqual(git(copy.work, "rev-parse", "HEAD"), newest)
        self.assertEqual((copy.work / "app.txt").read_text(), "two\n")
        self.assertEqual(git(copy.work, "status", "--porcelain"), "")
        self.assertEqual(git(copy.work, "symbolic-ref", "-q", "HEAD", check=False), "", "detached")
        self.assertEqual(git(copy.work, "branch", "--list", "--format=%(refname)", "refs/heads/*"), "")
        self.assertEqual(git(copy.work, "remote"), "origin")
        self.assertEqual(git(copy.work, "remote", "get-url", "origin"), str(self.origin))
        self.assertEqual(git(copy.work, "config", "user.email"), "owner@example.com")
        self.assertEqual((self.checkout / "app.txt").read_text(), "half done\n", "the owner's files are untouched")
        self.assertEqual(git(self.checkout, "branch", "--show-current"), "mine")
        nothing = self.copies.settle(self.make())
        self.assertFalse(nothing.anything, "the owner's branch is not the run's work")
        # And what the runbook does next works there.
        git(copy.work, "fetch", "-q", "origin")
        git(copy.work, "checkout", "-q", "-b", "feature/agent-x", "origin/main")

    def test_a_copy_can_start_from_another_base_and_keeps_the_checkouts_hooks(self):
        git(self.checkout, "checkout", "-q", "-b", "dev")
        (self.checkout / "app.txt").write_text("dev\n")
        dev = self.commit(self.checkout, "dev work")
        hook = self.checkout / ".git" / "hooks" / "pre-commit"
        hook.parent.mkdir(exist_ok=True)
        hook.write_text("#!/bin/sh\necho refused >&2; exit 1\n")
        hook.chmod(0o755)
        marker = self.tmp / "post-checkout-ran"
        (hook.parent / "post-checkout").write_text(f"#!/bin/sh\ntouch {marker}\n")
        (hook.parent / "post-checkout").chmod(0o755)
        copy = self.make("dev")
        self.assertFalse(marker.exists(), "the runner's own git runs no hook")
        self.assertEqual(git(copy.work, "rev-parse", "HEAD"), dev)
        (copy.work / "app.txt").write_text("changed\n")
        refused = subprocess.run(["git", "-C", str(copy.work), "commit", "-qam", "x"], capture_output=True, text=True)
        self.assertIn("refused", refused.stderr)
        self.assertEqual(self.copies.settle(copy).files, 1, "the runner's own commit does not run it")
        with self.assertRaises(workcopy.CopyError):
            self.copies.make(self.checkout, "no-such-branch")
        self.assertEqual(list(self.copies.root.iterdir()), [], "a copy that failed leaves nothing")

    def test_a_run_that_left_nothing_leaves_no_copy_and_no_ref(self):
        copy = self.make()
        (copy.work / "build").mkdir()
        (copy.work / "build" / "out.o").write_text("ignored")
        left = self.copies.settle(copy)
        self.assertFalse(left.anything)
        self.assertFalse(copy.root.exists())
        self.assertEqual(self.refs(), [])

    def test_commits_and_uncommitted_files_are_saved_and_given_to_the_next_run(self):
        copy = self.make()
        git(copy.work, "checkout", "-q", "-b", "feature/agent-x")
        (copy.work / "app.txt").write_text("committed\n")
        self.commit(copy.work, "part one")
        (copy.work / "app.txt").write_text("not committed\n")
        (copy.work / "new file.txt").write_text("new\n")
        left = self.copies.settle(copy)
        self.assertEqual((left.commits, left.files, left.kept), (1, 2, ""), left)
        self.assertFalse(copy.root.exists())
        self.assertEqual(self.refs(), [left.ref], "one ref holds all of it")
        self.assertEqual(git(self.checkout, "show", f"{left.ref}:app.txt"), "not committed")
        self.assertEqual(git(self.checkout, "show", f"{left.ref}:new file.txt"), "new")
        self.assertEqual(git(self.checkout, "show", f"{left.ref}~1:app.txt"), "committed")
        self.assertEqual(git(self.checkout, "status", "--porcelain"), "", "the checkout's files are untouched")

        after = self.copies.make(self.checkout, "")
        handed = self.copies.hand_over(after, THREAD)
        self.assertEqual(git(after.work, "rev-parse", handed), left.sha)
        self.assertEqual(git(after.work, "log", "--format=%s", handed, "--not", "--remotes=origin"),
                         "Uncommitted files a Maidan seat run left\npart one", "as the prompt says to read it")
        self.assertEqual((after.work / "app.txt").read_text(), "one\n", "it still starts from the base")
        self.assertFalse(self.copies.settle(after).anything, "what it was handed is not its own work")
        other = self.copies.make(self.checkout, "")
        self.assertEqual(self.copies.hand_over(other, "22222222-2222-2222-2222-222222222222"), "",
                         "another task is not shown it")

    def test_a_finished_run_ends_what_earlier_ones_left_unfinished(self):
        def run(text: str, finished: bool) -> workcopy.Left:
            copy = self.make()
            (copy.work / "app.txt").write_text(text)
            return self.copies.settle(copy, finished=finished)

        run("a\n", False)
        self.assertEqual(len(self.copies.earlier(self.checkout, THREAD)), 1)
        time.sleep(1.1)  # a run's name starts with its second
        done = run("b\n", True)
        self.assertEqual(git(self.checkout, "show", f"{done.ref}:app.txt"), "b", "kept all the same")
        self.assertEqual(self.copies.earlier(self.checkout, THREAD), [], "the next round starts from the base")
        time.sleep(1.1)
        last = run("c\n", False)
        self.assertEqual(self.copies.earlier(self.checkout, THREAD), [last.ref])

    def test_a_deleted_file_another_branch_and_a_stash_are_saved(self):
        copy = self.make()
        git(copy.work, "checkout", "-q", "-b", "side")
        (copy.work / "side.txt").write_text("side\n")
        self.commit(copy.work, "on a side branch")
        git(copy.work, "checkout", "-q", "-b", "feature/agent-x", "origin/main")
        (copy.work / "app.txt").write_text("stashed\n")
        git(copy.work, "stash", "push", "-q")
        (copy.work / "app.txt").unlink()
        left = self.copies.settle(copy)
        self.assertEqual((left.files, left.kept), (1, ""), left)
        self.assertEqual(git(self.checkout, "ls-tree", "--name-only", left.ref), ".gitignore")
        self.assertEqual(git(self.checkout, "show", f"{copy.saved}/heads/side:side.txt"), "side")
        self.assertEqual(git(self.checkout, "show", f"{copy.saved}/stash:app.txt"), "stashed")

    def test_commits_the_run_fetched_or_that_origin_has_are_not_its_work(self):
        copy = self.make()
        (self.checkout / "app.txt").write_text("two\n")
        self.commit(self.checkout, "second")
        git(self.checkout, "push", "-q", "origin", "main")
        git(self.checkout, "update-ref", "refs/remotes/origin/main", copy.base_sha)
        git(copy.work, "fetch", "-q", "origin")
        git(copy.work, "checkout", "-q", "-b", "feature/agent-x", "origin/main")
        self.assertFalse(self.copies.settle(copy).anything)
        self.assertEqual(self.refs(), [])

    def test_what_git_cannot_hold_keeps_the_copy(self):
        def nested(work: Path) -> None:
            subprocess.run(["git", "init", "-q", str(work / "vendor")], check=True)
            git(work / "vendor", "config", "user.name", "x")
            git(work / "vendor", "config", "user.email", "x@example.com")
            (work / "vendor" / "f").write_text("f")
            self.commit(work / "vendor", "nested")

        def two_stashes(work: Path) -> None:
            for text in ("a\n", "b\n"):
                (work / "app.txt").write_text(text)
                git(work, "stash", "push", "-q")

        def too_big(work: Path) -> None:
            with open(work / "core.dump", "wb") as f:
                f.truncate(workcopy.MAX_SAVED_BYTES + 1)

        def no_repository(work: Path) -> None:
            os.rename(work / ".git", work / "gone")

        for leave in (nested, two_stashes, too_big, no_repository):
            with self.subTest(leave.__name__):
                copy = self.make()
                leave(copy.work)
                left = self.copies.settle(copy)
                self.assertEqual(left.kept, str(copy.work))
                self.assertTrue(left.why)
                self.assertTrue(copy.work.is_dir(), "never deleted")
                self.assertEqual(self.copies.sweep(), [], "nor by a later runner")
                self.assertTrue(copy.work.is_dir())

    def test_a_harness_cannot_make_the_runner_run_its_commands(self):
        copy = self.make()
        ran = self.tmp / "ran"
        planted = self.tmp / "planted.sh"
        planted.write_text(f"#!/bin/sh\ntouch {ran}\ncat\n")
        planted.chmod(0o755)
        for key in ("core.fsmonitor", "core.sshCommand", "filter.x.clean", "filter.x.smudge", "filter.x.process",
                    "diff.external", "uploadpack.packObjectsHook", "core.pager", "gpg.program", "core.editor"):
            git(copy.work, "config", key, str(planted))
        git(copy.work, "config", "core.hooksPath", str(self.tmp / "hooks"))
        (self.tmp / "hooks").mkdir()
        for hook in ("pre-commit", "post-checkout", "reference-transaction", "post-index-change", "pre-push"):
            (self.tmp / "hooks" / hook).symlink_to(planted)
        (copy.work / ".gitattributes").write_text("* filter=x diff=x\n")
        (copy.work / "app.txt").write_text("changed\n")
        left = self.copies.settle(copy)
        self.assertFalse(ran.exists(), "a setting of the copy's ran outside the sandbox")
        self.assertEqual((left.files, left.kept), (2, ""), left)
        self.assertEqual(git(self.checkout, "config", "--local", "--get-regexp", "filter.*", check=False), "")

    def test_two_copies_of_one_repository_do_not_share_files_branches_or_settings(self):
        a, b = self.make(), self.make()
        for copy, text in ((a, "a\n"), (b, "b\n")):
            git(copy.work, "checkout", "-q", "-b", "feature/agent-x", "origin/main")
            (copy.work / "app.txt").write_text(text)
            self.commit(copy.work, text)
            git(copy.work, "config", "core.editor", text.strip())
        self.assertEqual((a.work / "app.txt").read_text(), "a\n")
        lefts = [self.copies.settle(c) for c in (a, b)]
        self.assertEqual([git(self.checkout, "show", f"{left.ref}:app.txt") for left in lefts], ["a", "b"])
        self.assertEqual(git(self.checkout, "branch", "--list", "feature/*"), "")

    def test_a_dead_runners_copy_is_settled_by_the_next_one(self):
        dead = subprocess.Popen(["true"])
        dead.wait()
        copy = self.make()
        (copy.work / "app.txt").write_text("half done\n")
        root = copy.root.with_name(copy.root.name.replace(f"-{os.getpid()}-", f"-{dead.pid}-"))
        copy.root.rename(root)
        copy.root = root
        sleeper = subprocess.Popen(["sleep", "60"])
        self.copies.record(copy, harness_pid=sleeper.pid)
        self.assertEqual(self.copies.sweep(), [], "its harness still runs")
        self.assertTrue(root.exists())
        sleeper.kill()
        sleeper.wait()
        ((_, left),) = self.copies.sweep()
        self.assertEqual(left.files, 1)
        self.assertFalse(root.exists())
        self.assertEqual(git(self.checkout, "show", f"{left.ref}:app.txt"), "half done")
        self.assertIn(THREAD, left.ref)

        never = self.make()
        root = never.root.with_name(never.root.name.replace(f"-{os.getpid()}-", f"-{dead.pid}-"))
        never.root.rename(root)
        self.assertEqual(self.copies.sweep(), [], "no harness was ever given it")
        self.assertFalse(root.exists())

    def test_a_checkout_that_is_itself_a_linked_worktree_or_has_no_remote_works(self):
        linked = self.tmp / "linked"
        git(self.checkout, "worktree", "add", "-q", str(linked), "-b", "linked")
        alone = self.tmp / "alone"
        subprocess.run(["git", "init", "-q", "-b", "main", str(alone)], check=True)
        git(alone, "config", "user.name", "Owner")
        git(alone, "config", "user.email", "owner@example.com")
        (alone / "app.txt").write_text("alone\n")
        self.commit(alone, "first")
        for checkout in (linked, alone):
            with self.subTest(checkout.name):
                copy = self.copies.make(checkout, "")
                self.copies.hand_over(copy, THREAD)
                (copy.work / "app.txt").write_text("changed\n")
                left = self.copies.settle(copy)
                self.assertEqual((left.files, left.kept), (1, ""), left)
                self.assertEqual(git(checkout, "show", f"{left.ref}:app.txt"), "changed")
                self.assertEqual(git(checkout, "status", "--porcelain"), "")

    def test_a_read_only_directory_in_the_copy_is_removed_too(self):
        copy = self.make()
        locked = copy.work / "build" / "mod"
        locked.mkdir(parents=True)
        (locked / "f").write_text("x")
        locked.chmod(0o500)
        self.assertFalse(self.copies.settle(copy).anything)
        self.assertFalse(copy.root.exists())

    def test_a_push_goes_to_origin_and_runs_the_checkouts_hook(self):
        copy = self.make()
        (copy.work / "app.txt").write_text("changed\n")
        left = self.copies.settle(copy)
        self.copies.push(self.checkout, left.sha, "seat/x")
        self.assertEqual(git(self.origin, "rev-parse", "seat/x"), left.sha)
        hook = self.checkout / ".git" / "hooks" / "pre-push"
        hook.write_text("#!/bin/sh\necho no pushing here >&2; exit 1\n")
        hook.chmod(0o755)
        with self.assertRaisesRegex(workcopy.CopyError, "."):
            self.copies.push(self.checkout, left.sha, "seat/y")

    def test_the_record_names_no_secret_and_the_copy_is_private(self):
        copy = self.make()
        self.assertEqual(copy.root.stat().st_mode & 0o777, 0o700)
        record = json.loads((copy.root / "run.json").read_text())
        self.assertEqual(set(record), {"checkout", "base_sha", "thread"})


if __name__ == "__main__":
    unittest.main()
