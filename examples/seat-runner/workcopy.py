"""A working copy of its own for every claim, and what a run left in it.

A copy is a clone that hard-links the checkout's objects, not a
`git worktree`. A linked worktree shares the checkout's `.git`, so a harness
that may commit in one may also write the checkout's hooks and its
`core.fsmonitor`, which run outside the sandbox the next time its owner uses
git there. A clone has a `.git` of its own, and it goes when the run ends.

That is also why the runner never runs git with a copy's own `.git` once a
harness has had it. It fetches from the copy (git's own advice for a
repository it does not trust) and compares the files against an index of its
own, both with the checkout's configuration.

Nothing a run left is thrown away. Its commits, and its uncommitted files as
one more commit, are kept in the checkout as
`refs/maidan-seat/<thread>/<run>/unfinished` (or `finished`, when the harness
ended well). When git cannot hold all of it, the copy itself stays.
"""
from __future__ import annotations

import json
import os
import re
import secrets
import shutil
import subprocess
import threading
import time
from collections.abc import Iterator
from dataclasses import dataclass
from pathlib import Path

SAVED = "refs/maidan-seat"
# Uncommitted files larger than this in all stay in the copy rather than go
# into the checkout's object store.
MAX_SAVED_BYTES = 200 * 1024**2
GIT_SECS = 900
RECORD = "run.json"
RUN_NAME = re.compile(r"^\d{8}-\d{6}-(\d+)-[0-9a-f]{4}$")
# The checkout's own settings that would be wrong in a copy: what describes
# its files, its layout or its branches. The rest (identity, signing,
# credentials, filters, remotes) come along.
NOT_COPIED = re.compile(
    r"^(core\.(bare|worktree|repositoryformatversion|filemode|ignorecase|precomposeunicode|symlinks|"
    r"fsmonitor|untrackedcache|sparsecheckout\w*)|extensions\..*|branch\..*|submodule\..*|include\..*|"
    r"includeif\..*|gc\..*|maintenance\..*)$", re.IGNORECASE)


class CopyError(Exception):
    pass


@dataclass
class Copy:
    root: Path  # the run's directory: the record, the runner's index, `work`
    checkout: Path
    base_sha: str
    thread: str = ""

    @property
    def work(self) -> Path:
        """The only part of it a harness is given."""
        return self.root / "work"

    finished: bool = False

    @property
    def saved(self) -> str:
        """Where the checkout keeps what this run left."""
        return f"{SAVED}/{self.thread or 'unclaimed'}/{self.root.name}"

    @property
    def ref(self) -> str:
        return f"{self.saved}/{'finished' if self.finished else 'unfinished'}"


@dataclass
class Left:
    """What a run left behind."""
    commits: int = 0
    files: int = 0
    # The commit in the checkout that holds all of it, and its ref.
    sha: str = ""
    ref: str = ""
    # The copy, when it had to stay, and why.
    kept: str = ""
    why: str = ""

    @property
    def anything(self) -> bool:
        return bool(self.commits or self.files or self.kept)


class WorkCopies:
    """`env` is the runner's environment without its secrets: git runs the
    checkout's credential helpers and filters."""

    def __init__(self, root: Path, env: dict[str, str]) -> None:
        self.root = root
        self.env = {k: v for k, v in env.items() if not k.startswith("GIT_")} | {
            "GIT_TERMINAL_PROMPT": "0",
            "GIT_OPTIONAL_LOCKS": "0",
            "GIT_AUTHOR_NAME": "Maidan seat runner", "GIT_AUTHOR_EMAIL": "seat-runner@localhost",
            "GIT_COMMITTER_NAME": "Maidan seat runner", "GIT_COMMITTER_EMAIL": "seat-runner@localhost",
        }
        self.locks: dict[Path, threading.Lock] = {}
        self.lock = threading.Lock()

    def git(self, *args: str, cwd: Path | None = None, index: Path | None = None, hooks: bool = False) -> str:
        """Run git with hooks off, and return what it printed."""
        cmd = ["git", *([] if hooks else ["-c", "core.hooksPath=/dev/null"]), "-c", "core.fsmonitor=false",
               "-c", "gc.auto=0", "-c", "maintenance.auto=false", *args]
        env = self.env | ({"GIT_INDEX_FILE": str(index)} if index else {})
        try:
            done = subprocess.run(cmd, cwd=cwd, env=env, stdin=subprocess.DEVNULL, capture_output=True,
                                  text=True, errors="surrogateescape", timeout=GIT_SECS)
        except subprocess.TimeoutExpired:
            raise CopyError(f"git {' '.join(args)[:120]}: over {GIT_SECS} s") from None
        if done.returncode != 0:
            said = [line for line in done.stderr.splitlines() if line.strip()]
            raise CopyError(f"git {' '.join(args)[:120]}: {said[-1][:300] if said else done.returncode}")
        return done.stdout

    def of(self, checkout: Path) -> threading.Lock:
        """One seat at a time writes a checkout's refs."""
        with self.lock:
            return self.locks.setdefault(checkout, threading.Lock())

    # ------------------------------------------------------------- before

    def make(self, checkout: Path, base: str) -> Copy:
        """A copy of `checkout` at `base` (`origin`'s default branch when
        empty), detached, with the same remotes."""
        name = f"{time.strftime('%Y%m%d-%H%M%S', time.gmtime())}-{os.getpid()}-{secrets.token_hex(2)}"
        copy = Copy(self.root / name, checkout, "")
        copy.root.mkdir(mode=0o700, parents=True)
        try:
            with self.of(checkout):
                remotes = self.git("-C", str(checkout), "remote").split()
                if "origin" in remotes:
                    try:
                        self.git("-C", str(checkout), "fetch", "--quiet", "origin")
                    except CopyError:
                        # Offline or signed out: what the checkout has is
                        # still a place to start, and the run fetches again.
                        pass
                copy.base_sha = self.git("-C", str(checkout), "rev-parse", "--verify",
                                         f"{self._base(checkout, base)}^{{commit}}").strip()
                self.record(copy)
                self.git("clone", "--quiet", "--local", "--no-checkout", "--origin", "seat-source",
                         str(checkout), str(copy.work))
                work = ("-C", str(copy.work))
                self.git(*work, "fetch", "--quiet", "--no-tags", "seat-source", "+refs/remotes/*:refs/remotes/*")
            self.git(*work, "remote", "remove", "seat-source")
            self._settings(checkout, copy.work)
            # After the settings: a filter such as LFS needs them.
            self.git(*work, "checkout", "--quiet", "--detach", "--force", copy.base_sha)
            for branch in self.git(*work, "for-each-ref", "--format=%(refname)", "refs/heads").split():
                self.git(*work, "update-ref", "-d", branch)
            return copy
        except (CopyError, OSError):
            self.discard(copy)
            raise

    def _base(self, checkout: Path, base: str) -> str:
        if base:
            return base
        try:
            return self.git("-C", str(checkout), "rev-parse", "--verify", "refs/remotes/origin/HEAD").strip()
        except CopyError:
            return "HEAD"

    def _settings(self, checkout: Path, work: Path) -> None:
        """The checkout's own settings, hooks and private ignore list, so a
        commit in the copy is made as one in the checkout would be."""
        listed = self.git("-C", str(checkout), "config", "--local", "--null", "--list")
        for entry in filter(None, listed.split("\0")):
            key, _, value = entry.partition("\n")
            if NOT_COPIED.match(key):
                continue
            if re.match(r"^remote\..*\.(push)?url$", key) and value.startswith("."):
                value = str((checkout / value).resolve())
            self.git("-C", str(work), "config", "--add", key, value)
        common = Path(self.git("-C", str(checkout), "rev-parse", "--path-format=absolute", "--git-common-dir").strip())
        hooks = common / "hooks"
        for hook in hooks.iterdir() if hooks.is_dir() else []:
            if hook.is_file() and hook.suffix != ".sample":
                (work / ".git" / "hooks").mkdir(exist_ok=True)
                shutil.copy2(hook, work / ".git" / "hooks" / hook.name)
        if (common / "info" / "exclude").is_file():
            (work / ".git" / "info").mkdir(exist_ok=True)
            shutil.copy2(common / "info" / "exclude", work / ".git" / "info" / "exclude")

    def hand_over(self, copy: Copy, thread: str) -> str:
        """Name the thread the copy is for, and give it what the last run of
        that thread on this machine left unfinished. Returns its ref in the
        copy, or an empty string. Nothing has run in the copy yet."""
        copy.thread = re.sub(r"[^0-9A-Za-z-]", "", thread)
        self.record(copy)
        earlier = self.earlier(copy.checkout, copy.thread)
        if not earlier:
            return ""
        self.git("-C", str(copy.work), "fetch", "--quiet", "--no-tags", str(copy.checkout),
                 f"+{earlier[-1]}:{SAVED}/earlier")
        return f"{SAVED}/earlier"

    def earlier(self, checkout: Path, thread: str) -> list[str]:
        """The refs of what runs of `thread` left unfinished here, since the
        last one that finished, oldest first."""
        refs = self.git("-C", str(checkout), "for-each-ref", "--format=%(refname)", f"{SAVED}/{thread}/").split()
        since: list[str] = []
        for ref in sorted(refs):  # a run's name starts with its time
            if ref.endswith("/finished"):
                since = []
            elif ref.endswith("/unfinished"):
                since.append(ref)
        return since

    def record(self, copy: Copy, **more: object) -> None:
        """What a later runner needs to settle this copy if this one dies."""
        path = copy.root / RECORD
        path.write_text(json.dumps({"checkout": str(copy.checkout), "base_sha": copy.base_sha,
                                    "thread": copy.thread, **more}) + "\n")

    def discard(self, copy: Copy) -> None:
        """Remove a copy no harness was given."""
        remove(copy.root)

    # -------------------------------------------------------------- after

    def settle(self, copy: Copy, finished: bool = False) -> Left:
        """Save what the run left, then remove the copy. Every process of the
        run is dead. A copy whose work could not all be saved stays."""
        copy.finished = finished
        try:
            with self.of(copy.checkout):
                left = self._save(copy)
        except (CopyError, OSError, ValueError) as e:
            left = Left(kept=str(copy.work), why=str(e)[:300])
        if left.kept:
            try:
                self.record(copy, kept=left.why)
            except OSError:
                pass
        else:
            remove(copy.root)
        return left

    def _save(self, copy: Copy) -> Left:
        there = ("-C", str(copy.checkout))
        try:
            self.git(*there, "fetch", "--quiet", "--no-tags", "--no-write-fetch-head", "--no-recurse-submodules",
                     str(copy.work), f"+HEAD:{copy.ref}", f"+refs/heads/*:{copy.saved}/heads/*",
                     f"+refs/stash*:{copy.saved}/stash*", f"+refs/remotes/*:{copy.saved}/remotes/*")
            return self._save_files(copy)
        finally:
            self._drop(copy, f"{copy.saved}/remotes/")

    def _save_files(self, copy: Copy) -> Left:
        there = ("-C", str(copy.checkout))
        ref = copy.ref
        # What the run started from or fetched is not its work.
        known = ("--not", copy.base_sha, "--remotes", f"--glob={copy.saved}/remotes/*")
        left = Left(commits=int(self.git(*there, "rev-list", "--count", ref, *known)), ref=ref)
        git_dir = self.git(*there, "rev-parse", "--absolute-git-dir").strip()
        index = copy.root / "index"

        def files(*args: str) -> str:
            return self.git("--git-dir", git_dir, "--work-tree", str(copy.work), "-c", "core.sparseCheckout=false",
                            "-c", "core.bare=false", *args, cwd=copy.work, index=index)

        files("read-tree", ref)
        # The first letter compares the index with the checkout's own HEAD,
        # which is not this run's business; the second, the files with it.
        changed = [entry[3:] for entry in files("status", "--porcelain=v1", "-z", "--untracked-files=all",
                                                "--no-renames", "--ignore-submodules=all").split("\0")
                   if entry and entry[1] != " "]
        left.files = len(changed)
        if changed:
            size = sum(self._size(copy.work / path) for path in changed)
            if size > MAX_SAVED_BYTES:
                return self._stay(copy, left, f"{size // 1024**2} MB of uncommitted files")
            files("add", "--all", "--", ".")
            tree = files("write-tree").strip()
            sha = self.git(*there, "commit-tree", tree, "-p", ref, "-m",
                           "Uncommitted files a Maidan seat run left").strip()
            self.git(*there, "update-ref", ref, sha)
        nested = [path for path in self._gitlinks(files("ls-files", "--stage", "-z"))
                  if os.path.lexists(copy.work / path / ".git")]
        if nested:
            return self._stay(copy, left, f"holds another repository at {nested[0]}")
        if self._older_stashes(copy):
            return self._stay(copy, left, "holds more than one stash")
        # Another branch or a stash is saved only for what HEAD lacks.
        for other in self._refs(copy, f"{copy.saved}/heads/", f"{copy.saved}/stash"):
            extra = int(self.git(*there, "rev-list", "--count", other, *known, ref))
            if extra:
                left.commits += extra
            else:
                self.git(*there, "update-ref", "-d", other)
        if not (left.commits or left.files):
            self._drop(copy, f"{copy.saved}/")
            return Left()
        left.sha = self.git(*there, "rev-parse", ref).strip()
        return left

    @staticmethod
    def _stay(copy: Copy, left: Left, why: str) -> Left:
        left.kept, left.why = str(copy.work), why
        return left

    @staticmethod
    def _size(path: Path) -> int:
        try:
            return os.lstat(path).st_size
        except OSError:  # deleted
            return 0

    @staticmethod
    def _gitlinks(listed: str) -> Iterator[str]:
        for entry in filter(None, listed.split("\0")):
            if entry.startswith("160000 "):
                yield entry.partition("\t")[2]

    @staticmethod
    def _older_stashes(copy: Copy) -> bool:
        """`refs/stash` is only the newest; the others are in its log, which a
        fetch does not carry."""
        log = copy.work / ".git" / "logs" / "refs" / "stash"
        try:
            with open(log, "rb") as f:
                return sum(1 for _, _ in zip(f, range(2))) > 1
        except OSError:
            return False

    def _refs(self, copy: Copy, *under: str) -> list[str]:
        return self.git("-C", str(copy.checkout), "for-each-ref", "--format=%(refname)", *under).split()

    def _drop(self, copy: Copy, under: str) -> None:
        for ref in self._refs(copy, under):
            self.git("-C", str(copy.checkout), "update-ref", "-d", ref)

    def push(self, checkout: Path, sha: str, branch: str) -> None:
        """Push a saved commit to `origin`, with the checkout's own hooks."""
        self.git("-C", str(checkout), "push", "--quiet", "origin", f"{sha}:refs/heads/{branch}", hooks=True)

    def sweep(self) -> list[tuple[Copy, Left]]:
        """Settle the copies of runners that died. A copy whose harness still
        runs waits for the next start, and one that was kept stays."""
        settled = []
        for root in sorted(self.root.iterdir()) if self.root.is_dir() else []:
            m = RUN_NAME.match(root.name)
            if not m or root.is_symlink() or not root.is_dir() or alive(int(m.group(1))):
                continue
            try:
                record = json.loads((root / RECORD).read_text())
                copy = Copy(root, Path(record["checkout"]), str(record["base_sha"]), str(record["thread"]))
                kept, harness = "kept" in record, record.get("harness_pid")
            except (OSError, ValueError, KeyError, TypeError):
                continue
            if kept or (isinstance(harness, int) and alive(harness)):
                continue
            if harness is None:
                self.discard(copy)
                continue
            settled.append((copy, self.settle(copy)))
        return settled


def remove(root: Path) -> None:
    """Remove a tree, directories a tool made read-only (Go's module cache)
    included. Never through a symlink."""
    shutil.rmtree(root, ignore_errors=True)
    if root.is_dir() and not root.is_symlink():
        for directory, _, _ in os.walk(root):
            os.chmod(directory, 0o700)
        shutil.rmtree(root, ignore_errors=True)


def alive(pid: int) -> bool:
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    except PermissionError:
        pass
    return True
