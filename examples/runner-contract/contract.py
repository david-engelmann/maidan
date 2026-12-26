#!/usr/bin/env python3
"""Does a runner keep Maidan's runner contract? docs/Runner-Contract.md says
what each check means and why.

    contract.py                                  # the runners in this repository
    contract.py --runner 'python3 my_runner.py'  # yours

Starts a server (`MAIDAN_BIN_DIR`, else the last debug build), then gives each
runner a task for each scenario. A runner is one command that works at most
one task and exits. It is judged only by what the server holds afterwards and
by whether its processes are gone, never by what it prints. It gets:

    MAIDAN_URL, MAIDAN_TOKEN, MAIDAN_WORKSPACE   the server, as its own agent
    RUNNER_REPO         the repository to claim for, owner/name
    RUNNER_CHECKOUT     a clone of it, with an `origin`; the base is `main`
    RUNNER_LEASE_SECS   the lease to take
    RUNNER_STATE_DIR    a directory of its own that outlives a run
    RUNNER_MODEL_URL    a chat-completions endpoint that plays the model
    RUNNER_AGENT        a command that plays a whole coding agent: give it a
                        prompt naming thread_id and claim_lease_id

Standard library only.
"""
from __future__ import annotations

import argparse
import contextlib
import json
import os
import secrets
import shlex
import signal
import socket
import subprocess
import sys
import tempfile
import threading
import time
import traceback
import urllib.error
import urllib.request
from concurrent.futures import ThreadPoolExecutor
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent.parent
sys.path.insert(0, str(HERE))
import script  # noqa: E402

RUNNERS = {
    "seat-runner": [sys.executable, str(HERE / "seat_runner.py")],
    "openrouter": [sys.executable, str(HERE / "openrouter.py")],
}
MODEL = "example/scripted"
LEASE_SECS = 3
# A run is over this long after its lease is gone, at most: a renewal's wait,
# the refusal, and time to stop what it started.
STOP_SECS = 20
RUN_SECS = 60


class Broken(Exception):
    """The runner did not get far enough to judge the rest."""


class Api:
    def __init__(self, url: str, token: str) -> None:
        self.url, self.token = url, token

    def __call__(self, method: str, path: str, body: object = None) -> object:
        req = urllib.request.Request(self.url + path, method=method,
                                     data=None if body is None else json.dumps(body).encode())
        req.add_header("Authorization", f"Bearer {self.token}")
        req.add_header("Content-Type", "application/json")
        try:
            with urllib.request.urlopen(req, timeout=30) as resp:
                text = resp.read()
        except urllib.error.HTTPError as err:
            with err:
                raise RuntimeError(f"{method} {path}: {err.code} {err.read().decode()[:300]}") from None
        try:
            return json.loads(text) if text else None
        except ValueError:
            return text.decode()  # an artifact is not JSON


class Models:
    """The scripted model, one for each task: `/{key}/chat/completions` for a
    runner that calls a model, `/{key}/steps` for the scripted agent."""

    def __init__(self) -> None:
        self.tasks: dict[str, dict] = {}
        models = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *_: object) -> None:
                pass

            def answer(self, status: int, body: object) -> None:
                data = json.dumps(body).encode()
                self.send_response(status)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(data)))
                self.end_headers()
                self.wfile.write(data)

            def do_GET(self) -> None:  # noqa: N802
                _, key, what = self.path.split("/", 2)
                task = models.tasks[key]
                if what == "models":
                    self.answer(200, {"data": [{"id": MODEL, "pricing": {"prompt": "0", "completion": "0"}}]})
                else:
                    self.answer(200, script.steps(task["scenario"], task["first"], task["planted"]))

            def do_POST(self) -> None:  # noqa: N802
                _, key, what = self.path.split("/", 2)
                task = models.tasks[key]
                body = json.loads(self.rfile.read(int(self.headers.get("Content-Length", 0))) or b"null")
                if what == "told":
                    task["told"] = json.dumps(body)
                    return self.answer(200, {})
                said = [m for m in body["messages"] if m["role"] == "assistant"]
                task["told"] = json.dumps([m for m in body["messages"] if m["role"] != "assistant"])
                plan = script.steps(task["scenario"], task["first"], task["planted"])
                step = plan[min(len(said), len(plan) - 1)]
                if step == "quota":
                    return self.answer(429, {"error": {"message": script.QUOTA_SAID, "code": "insufficient_quota"}})
                tools = {t["function"]["name"] for t in body.get("tools", [])}
                self.answer(200, {"choices": [{"message": script.chat_message(step, tools)}],
                                  "usage": {"prompt_tokens": 100, "completion_tokens": 10}})

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.url = f"http://127.0.0.1:{self.server.server_address[1]}"
        threading.Thread(target=self.server.serve_forever, daemon=True).start()


def descendants(pid: int) -> set[int]:
    """`pid` and every process under it."""
    children: dict[int, list[int]] = {}
    for line in subprocess.run(["ps", "-Ao", "pid=,ppid="], capture_output=True, text=True, check=True).stdout.splitlines():
        child, parent = map(int, line.split())
        children.setdefault(parent, []).append(child)
    found, todo = set(), [pid]
    while todo:
        at = todo.pop()
        found.add(at)
        todo += children.get(at, [])
    return found


def alive(pids: set[int]) -> set[int]:
    rows = subprocess.run(["ps", "-Ao", "pid=,stat="], capture_output=True, text=True, check=True).stdout.splitlines()
    return {int(pid) for pid, stat in (row.split(None, 1) for row in rows) if int(pid) in pids and "Z" not in stat}


class Wire:
    """Everything a runner sends the server, on its way there."""

    def __init__(self, server: str) -> None:
        self.sent: list[tuple[str, bytes]] = []
        wire = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *_: object) -> None:
                pass

            def forward(self) -> None:
                body = self.rfile.read(int(self.headers.get("Content-Length", 0)))
                wire.sent.append((self.path, body))
                headers = {k: v for k, v in self.headers.items() if k.lower() not in ("host", "connection", "accept-encoding")}
                request = urllib.request.Request(server + self.path, method=self.command, data=body or None, headers=headers)
                try:
                    answer = urllib.request.urlopen(request, timeout=RUN_SECS)
                except urllib.error.HTTPError as refused:
                    answer = refused
                with answer:
                    data = answer.read()
                    self.send_response(answer.status)
                    for name, value in answer.headers.items():
                        if name.lower() not in ("content-length", "transfer-encoding", "connection"):
                            self.send_header(name, value)
                self.send_header("Content-Length", str(len(data)))
                self.end_headers()
                self.wfile.write(data)

            do_GET = do_POST = do_PUT = do_PATCH = do_DELETE = forward  # noqa: N815

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.url = f"http://127.0.0.1:{self.server.server_address[1]}"
        threading.Thread(target=self.server.serve_forever, daemon=True).start()


class Case:
    """One runner on one task."""

    def __init__(self, world: "World", name: str, command: list[str], scenario: str) -> None:
        self.world, self.scenario, self.command = world, scenario, command
        self.results: list[tuple[bool, str]] = []
        key = f"{name}-{scenario}"
        self.repo = f"contract/{key}"
        self.dir = world.dir / key
        self.dir.mkdir(parents=True)
        self.member, token = world.agent(key)
        self.api = world.api
        self.wire = Wire(world.url)
        # A secret in the runner's environment under a name that says so, one
        # that only its shape gives away, and the runner's own token.
        self.planted = {"the runner's token": token, "a key in its environment": f"planted {secrets.token_urlsafe(12)}",
                        "a token its agent found": "ghp_" + secrets.token_hex(18)}
        self.task = {"scenario": scenario, "first": True, "told": "", "planted": self.planted["a token its agent found"]}
        world.models.tasks[key] = self.task
        self.env = {
            **{k: v for k, v in os.environ.items() if not k.startswith(("MAIDAN_", "RUNNER_"))},
            "MAIDAN_URL": self.wire.url, "MAIDAN_TOKEN": token, "MAIDAN_WORKSPACE": world.workspace,
            "RUNNER_REPO": self.repo, "RUNNER_CHECKOUT": str(self.checkout()),
            "RUNNER_LEASE_SECS": str(LEASE_SECS), "RUNNER_STATE_DIR": str(self.dir / "state"),
            "RUNNER_MODEL": MODEL, "RUNNER_MODEL_URL": f"{world.models.url}/{key}",
            "RUNNER_AGENT": str(world.agent_command), "CONTRACT_API_KEY": self.planted["a key in its environment"],
        }
        (self.dir / "state").mkdir()
        self.thread = self.api("POST", f"/channels/{world.channel}/threads",
                               {"title": f"Add the work file ({key})"})["id"]
        self.api("POST", f"/threads/{self.thread}/messages", {"body": "Add work.txt to the repository."})
        # Only a task with a footprint is offered to a claim that names a
        # repository, so a task without one waits for ever.
        self.api("PUT", f"/threads/{self.thread}/footprint", {
            "repo": self.repo, "mode": "exclusive", "items": [{"kind": "path", "value": script.FILE}]})
        self.api("PUT", f"/threads/{self.thread}/attributes", {"kind": "change", "engine": "session"})
        # lease -> whether it was acknowledged, and each expiry seen on it.
        self.leases: dict[str, dict] = {}

    def checkout(self) -> Path:
        origin, clone = self.dir / "origin.git", self.dir / "checkout"
        git = ["git", "-c", "user.name=contract", "-c", "user.email=contract@invalid", "-c", "init.defaultBranch=main"]
        for args in (["init", "-q", "--bare", str(origin)], ["clone", "-q", str(origin), str(clone)]):
            subprocess.run([*git, *args], check=True, capture_output=True)
        (clone / "README.md").write_text("A repository for the runner contract.\n")
        for args in (["add", "README.md"], ["commit", "-q", "-m", "start"], ["push", "-q", "origin", "HEAD:main"],
                     ["remote", "set-head", "origin", "main"]):
            subprocess.run([*git, "-C", str(clone), *args], check=True, capture_output=True)
        return clone

    # ------------------------------------------------------------ the runner

    def start(self) -> subprocess.Popen:
        with open(self.dir / "runner.log", "ab") as log:
            return subprocess.Popen(self.command, env=self.env, cwd=self.dir, stdin=subprocess.DEVNULL,
                                    stdout=log, stderr=log, start_new_session=True)

    def watch(self) -> dict:
        """The task as it is, noting what its claim shows."""
        thread = self.api("GET", f"/threads/{self.thread}")
        lease = thread.get("claim_lease_id")
        if lease and thread.get("assignee_id") == self.member:
            seen = self.leases.setdefault(lease, {"acknowledged": False, "expiries": set()})
            seen["acknowledged"] |= bool(thread.get("work_started_at"))
            seen["expiries"].add(thread.get("assignment_expires_at"))
        return thread

    def run(self, secs: float = RUN_SECS) -> None:
        """One run, to its end."""
        runner = self.start()
        end = time.monotonic() + secs
        while runner.poll() is None:
            self.watch()
            if time.monotonic() > end:
                self.kill(runner)
                raise Broken(f"the run was not over after {secs:.0f} s")
            time.sleep(0.15)

    def until_working(self, runner: subprocess.Popen) -> dict:
        """Wait until the runner has acknowledged a claim and its work is
        under way."""
        end = time.monotonic() + RUN_SECS
        while time.monotonic() < end:
            thread = self.watch()
            if thread.get("work_started_at") and thread.get("assignee_id") == self.member:
                time.sleep(2)
                return self.watch()
            if runner.poll() is not None:
                break
            time.sleep(0.15)
        self.kill(runner)
        raise Broken("the runner never acknowledged a claim")

    def kill(self, runner: subprocess.Popen) -> None:
        """The machine dies: everything at once, with no time to tidy up."""
        for pid in descendants(runner.pid):
            with contextlib.suppress(ProcessLookupError):
                os.kill(pid, signal.SIGKILL)
        runner.wait()

    # -------------------------------------------------------------- the judge

    def check(self, ok: bool, what: str) -> None:
        self.results.append((bool(ok), what))

    def events(self, kind: str) -> list[dict]:
        found = self.api("GET", f"/workspaces/{self.world.workspace}/events"
                                f"?thread_id={self.thread}&types={kind}&limit=200")
        return found if isinstance(found, list) else found["events"]

    def result(self) -> object:
        try:
            return self.api("GET", f"/threads/{self.thread}/result")
        except RuntimeError as err:
            if " 404 " in str(err):
                return None
            raise

    def reports(self) -> int:
        return len(self.events("usage_reported"))

    def let_go(self) -> dict:
        thread = self.watch()
        self.check(not thread.get("assignee_id") and not thread.get("claim_lease_id"),
                   "release: the claim is gone when the run is")
        return thread

    # ---------------------------------------------------------- the scenarios

    def first_run(self) -> dict:
        """The task's first run. What its one claim showed."""
        self.run()
        if len(self.leases) != 1:
            raise Broken(f"claim: one run took {len(self.leases)} claims on the task")
        [seen] = self.leases.values()
        return seen

    def deliver(self) -> None:
        seen = self.first_run()
        self.check(seen["acknowledged"], "acknowledge: the claim was acknowledged")
        self.check(len(seen["expiries"]) > 1 and not self.events("claim_expired"),
                   f"renew: {script.WORK_SECS} s of work kept a {LEASE_SECS} s lease")
        self.check(self.reports() >= 1, "usage: what the run used was reported under its claim")
        self.check(len(self.events("thread_result_set")) == 1 and self.result(),
                   "deliver: the result was set, once")
        self.check(not [path for path, _ in self.wire.sent if path.endswith("/run-record") or "/artifacts" in path],
                   "record: no transcript is sent to a workspace that did not ask for one")
        thread = self.let_go()
        self.check(thread["state"] == "in_review", "review: the task was handed over for review")

        self.api("POST", f"/threads/{self.thread}/reviews",
                 {"decision": "request_changes", "note": "Say it louder."})
        self.task["first"] = False
        self.run()
        self.check(len(self.leases) == 2, "review: work sent back was claimed afresh")
        self.check("Say it louder." in self.task["told"], "review: the next run was told what the reviewer said")
        self.check(self.watch()["state"] == "in_review" and len(self.events("thread_result_set")) == 2,
                   "review: and handed over again")
        self.let_go()

    def ask(self) -> None:
        runner = self.start()
        question: dict = {}
        end = time.monotonic() + RUN_SECS
        while not question and runner.poll() is None and time.monotonic() < end:
            question = self.watch().get("question") or {}
            time.sleep(0.15)
        if not question:
            self.kill(runner)
            raise Broken("ask: no question was put to a person")
        # A person takes longer to answer than the lease lasts.
        time.sleep(LEASE_SECS + 2)
        self.check(len(question.get("options") or []) >= 2, "ask: the question has the answers a person can pick")
        self.check(self.result() is None and self.watch()["state"] == "open", "ask: nothing is delivered on a guess")
        self.api("POST", f"/threads/{self.thread}/question/answer",
                 {"question_id": question["id"], "option": script.ANSWER})
        self.task["first"] = False
        # The run that asked goes on, or it let go and a later one takes it up.
        with contextlib.suppress(subprocess.TimeoutExpired):
            runner.wait(RUN_SECS)
        self.kill(runner)
        while self.watch()["state"] == "open" and time.monotonic() < end + RUN_SECS:
            self.run()
        self.check(script.OPTIONS[script.ANSWER]["label"] in self.task["told"], "ask: the model was told the answer")
        thread = self.let_go()
        self.check(((thread.get("question") or {}).get("answer") or {}).get("received_at"), "ask: and the runner said it had been read")
        self.check(thread["state"] == "in_review" and len(self.events("thread_result_set")) == 1,
                   "ask: then the work was delivered, once")

    def restart(self) -> None:
        runner = self.start()
        self.until_working(runner)
        self.kill(runner)
        [dead] = self.leases
        self.task["first"] = False
        end = time.monotonic() + RUN_SECS
        while self.watch()["state"] == "open" and time.monotonic() < end:
            self.run()
            time.sleep(0.5)
        self.check(self.watch()["state"] == "in_review", "restart: the task a dead run held was finished")
        self.check(len(self.events("thread_result_set")) == 1, "restart: and delivered once")
        self.check(len(self.leases) == 2 and dead in self.leases,
                   "restart: under a claim of its own, once the dead run's had lapsed")
        self.let_go()

    def lost_lease(self) -> None:
        runner = self.start()
        self.until_working(runner)
        processes = descendants(runner.pid)
        # Somebody else is given the task.
        self.api("PUT", f"/threads/{self.thread}/assignee", {"assignee_id": self.world.other})
        try:
            runner.wait(STOP_SECS)
        except subprocess.TimeoutExpired:
            self.kill(runner)
            self.check(False, f"lost lease: the run stops within {STOP_SECS} s of losing its claim")
        else:
            self.check(True, f"lost lease: the run stops within {STOP_SECS} s of losing its claim")
            time.sleep(0.5)
            self.check(not alive(processes), "lost lease: and so does everything it started")
        thread = self.watch()
        self.check(thread.get("assignee_id") == self.world.other, "lost lease: the new holder keeps the task")
        self.check(self.result() is None and thread["state"] == "open", "lost lease: nothing was delivered")

    def quota(self) -> None:
        self.first_run()
        thread = self.let_go()
        self.check(self.result() is None and thread["state"] == "open", "quota: the task is back in the queue")
        self.check(thread.get("checkpoint"), "checkpoint: the next worker is told where the work stands")
        self.check(self.reports() >= 1, "usage: what the run used before it stopped was reported")
        declined = [e for e in self.events("thread_assignment_changed") if "no capacity" in json.dumps(e)]
        self.check(declined, "quota: the release says there was no capacity, so it is not a failed attempt")
        self.run()
        self.check(len(self.leases) == 1, "quota: and nothing more is claimed while the quota is out")

    def record(self) -> None:
        self.first_run()
        self.let_go()
        runs = self.api("GET", f"/threads/{self.thread}/runs")
        kept = runs[0].get("record")
        # A transcript is a runner's choice, and the ones here chose it.
        if kept or self.command in RUNNERS.values():
            transcript = self.api("GET", f"/artifacts/{kept['sha256']}") if kept else ""
            self.check(script.KEPT in str(transcript), "record: what the agent printed was kept with its claim")
        for what, secret in self.planted.items():
            leaked = [path for path, body in self.wire.sent if secret.encode() in body]
            self.check(not leaked, f"record: {what} was printed, and never sent" + (f" (sent to {leaked[0]})" if leaked else ""))

    def go(self) -> Case:
        try:
            getattr(self, self.scenario.replace("-", "_"))()
        except Broken as err:
            self.check(False, str(err))
        except Exception:  # noqa: BLE001 - one broken case must not hide the others
            self.check(False, traceback.format_exc(limit=3))
        return self


class World:
    """A server with one workspace, one channel, and somebody else in it."""

    def __init__(self, bin_dir: Path, tmp: Path) -> None:
        self.dir = tmp
        self.models = Models()
        with socket.socket() as free:
            free.bind(("127.0.0.1", 0))
            port = free.getsockname()[1]
        self.url = f"http://127.0.0.1:{port}"
        token = secrets.token_hex(24)
        self.log = open(tmp / "server.log", "wb")  # noqa: SIM115 - it outlives this call
        self.server = subprocess.Popen(
            [str(bin_dir / "maidan-server")], stdout=self.log, stderr=self.log,
            env={"PATH": os.environ["PATH"], "HOME": str(tmp), "MAIDAN_BIND": f"127.0.0.1:{port}",
                 "DATABASE_URL": f"sqlite://{tmp}/maidan.db?mode=rwc", "MAIDAN_RATE_LIMIT_MAX": "0",
                 # A server that has just started leaves lapsed claims alone for
                 # ten minutes; this one has no holders to wait for.
                 "MAIDAN_CLAIM_REAPER_BOOT_GRACE_SECS": "0",
                 "ARTIFACT_LOCALFS_ROOT": str(tmp / "artifacts"),
                 "MAIDAN_ALLOW_INSECURE_DEV_KEK": "1",
                 "MAIDAN_SESSION_SECRET": secrets.token_hex(24), "MAIDAN_DEV_ADMIN_TOKEN": token})
        self.api = Api(self.url, token)
        for _ in range(240):
            if self.server.poll() is not None:
                break
            try:
                me = self.api("GET", "/me")
                break
            except (OSError, RuntimeError):
                time.sleep(0.25)
        else:
            me = None
        if self.server.poll() is not None or not me:
            sys.exit(f"the server did not start:\n{(tmp / 'server.log').read_text()[-2000:]}")
        self.workspace = me["workspace_id"]
        self.channel = self.api("POST", f"/workspaces/{self.workspace}/channels",
                                {"name": "contract", "private": False})["id"]
        self.other, _ = self.agent("somebody-else")
        # One path to run, for a runner whose config takes a program.
        self.agent_command = tmp / "scripted-agent"
        self.agent_command.write_text(f"#!/bin/sh\nexec {shlex.quote(sys.executable)} "
                                      f"{shlex.quote(str(HERE / 'agent.py'))} \"$@\"\n")
        self.agent_command.chmod(0o755)

    def agent(self, name: str) -> tuple[str, str]:
        """An agent of its own for each case: its member id and token."""
        caps = ["workspace:read", "workspace:write", "member:self", "message:post", "thread:transition",
                "artifact:upload"]
        app = self.api("POST", f"/workspaces/{self.workspace}/apps", {"slug": name, "name": name})
        installed = self.api("POST", f"/workspaces/{self.workspace}/apps/{app['id']}/install",
                             {"granted_capabilities": caps})
        minted = self.api("POST", f"/workspaces/{self.workspace}/app-installations/{installed['id']}/tokens",
                          {"label": name, "capabilities": caps})
        return minted["bot_member_id"], minted["secret"]

    def close(self) -> None:
        self.server.terminate()
        self.server.wait(20)
        self.log.close()
        self.models.server.shutdown()


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--runner", action="append", metavar="COMMAND",
                        help="a runner to test, as one command line; default: the ones in this repository")
    parser.add_argument("--scenario", action="append", choices=script.STEPS, help="default: all")
    parser.add_argument("--keep", type=Path, metavar="DIR", help="work here and keep the logs")
    args = parser.parse_args()
    runners = {Path(shlex.split(r)[-1]).stem: shlex.split(r) for r in args.runner} if args.runner else RUNNERS
    bin_dir = Path(os.environ.get("MAIDAN_BIN_DIR") or
                   Path(os.environ.get("CARGO_TARGET_DIR") or ROOT / "target") / "debug")
    if not (bin_dir / "maidan-server").exists():
        sys.exit(f"no maidan-server in {bin_dir}: build it, or set MAIDAN_BIN_DIR")

    with tempfile.TemporaryDirectory(prefix="runner-contract-") as made:
        tmp = args.keep or Path(made)
        tmp.mkdir(parents=True, exist_ok=True)
        world = World(bin_dir.resolve(), tmp.resolve())
        try:
            chosen = args.scenario or script.STEPS
            cases = []
            # Only the last ones find a workspace that keeps run records.
            for recorded in (False, True):
                if recorded:
                    world.api("PUT", f"/workspaces/{world.workspace}/run-records", {"enabled": True})
                now = [Case(world, name, command, scenario) for name, command in runners.items()
                       for scenario in chosen if (scenario == "record") == recorded]
                with ThreadPoolExecutor(len(now) or 1) as pool:
                    cases += pool.map(Case.go, now)
        finally:
            world.close()
        failed = 0
        for case in cases:
            print(f"\n{case.repo.removeprefix('contract/')}")
            for ok, what in case.results:
                print(f"  {'ok  ' if ok else 'FAIL'}  {what}")
            broken = [what for ok, what in case.results if not ok]
            failed += len(broken)
            if broken:
                log = (case.dir / "runner.log").read_text(errors="replace")
                print("  the runner said:\n    " + "\n    ".join(log[-1500:].splitlines()))
        total = sum(len(case.results) for case in cases)
        print(f"\n{total - failed} of {total} checks passed")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
