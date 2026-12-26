"""What the scripted model does in each scenario, for a runner that calls a
model itself (`RUNNER_MODEL_URL`) and for one that starts a coding agent
(`RUNNER_AGENT`, agent.py). Neither can tell which runner it is in."""
from __future__ import annotations

import json

# Longer than the lease the contract hands out, so a claim that is not renewed
# lapses under the work.
WORK_SECS = 6
FILE = "work.txt"
QUESTION = "Which colour should the banner be?"
WHY_NOW = "The banner cannot be drawn without it."
OPTIONS = [{"label": "Blue", "detail": "Matches the site."}, {"label": "Green", "detail": "Matches the logo."}]
# What the person picks, and so what the model must be told before it goes on.
ANSWER = 1
QUOTA_SAID = "You've hit your usage limit (insufficient_quota)."

# The steps of a task's first run. Every later run of it finishes.
STEPS = {
    "deliver": ["write", f"work {WORK_SECS}", "finish"],
    "ask": ["write", "ask", "finish"],
    "restart": ["write", "work 60", "finish"],
    "lost-lease": ["write", "work 60", "finish"],
    "quota": ["write", "work 1", "quota"],
    "record": ["write", "leak", "finish"],
}
# An agent prints things worth keeping beside things that must not be kept.
KEPT = "the banner is drawn in green"


def steps(scenario: str, first: bool, planted: str) -> list[str]:
    """A task's steps. `planted` is a secret nobody told the runner about,
    which only its shape gives away."""
    return [f"leak {planted}" if step == "leak" else step
            for step in (STEPS[scenario] if first else ["write", "finish"])]


def chat_message(step: str, tools: set[str]) -> dict:
    """The chat-completions message for one step."""
    def call(name: str, **params: object) -> dict:
        return {"role": "assistant", "content": None, "tool_calls": [
            {"id": "call_1", "type": "function", "function": {"name": name, "arguments": json.dumps(params)}}]}

    if step == "write":
        return call("write_file", path=FILE, content="done by the scripted model\n")
    if step.startswith("work"):
        return call("run", command=f"sleep {step.split()[1]}")
    if step.startswith("leak"):
        return call("run", command=f"env; echo {step.split()[1]}; echo {KEPT}")
    if step == "ask" and "ask_person" in tools:
        return call("ask_person", question=QUESTION, why_now=WHY_NOW, options=OPTIONS)
    if step == "ask":
        return {"role": "assistant", "content": f"A person has to decide: {QUESTION}"}
    return call("finish", status="changed", title="Add the work file", summary="Adds work.txt.\n\n## Testing\n\nNone.")
