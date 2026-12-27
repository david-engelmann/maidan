import assert from "node:assert/strict";
import { test } from "node:test";
import type { Credentials } from "../src/core/api.ts";
import { AdviceApi, LAND_TITLE, adviceBy, concernCount, judgmentLine, percent, readingOf, reasonText, rowMark, sureness, type Advice } from "../src/core/advice.ts";

const session: Credentials = { base: "http://h", pastedToken: "", tokenSession: false, sessionMemberId: "me" };
const bearer: Credentials = { base: "http://h", pastedToken: "tok", tokenSession: false, sessionMemberId: null };

function api(responses: Array<{ status?: number; body?: unknown }>, creds = session) {
  const calls: Array<{ url: string; init?: RequestInit }> = [];
  let i = 0;
  const fn = async (url: string, init?: RequestInit) => {
    calls.push({ url, init });
    const r = responses[Math.min(i++, responses.length - 1)];
    return new Response(JSON.stringify(r.body ?? {}), { status: r.status ?? 200, headers: { "content-type": "application/json" } });
  };
  return { api: new AdviceApi(fn, () => creds, () => "session"), calls };
}

const advice: Advice = {
  provider: "typesafe",
  model: "jev-1.14.0",
  land: "amber",
  reasons: ["tests_not_reported"],
  judgments: [
    { id: "done", label: "Does what the task asks", probability: 0.94, answer: "yes", reading: "Does what the task asks", concern: false },
    { id: "tests_passed", label: "Reports passing tests", probability: 0.012, answer: "no", reading: "Reports no passing tests", concern: true },
    { id: "flags_risk", label: "Warns about a risk", probability: 0.5, answer: "unsettled", reading: "Unclear whether the agent flags a risk", concern: true },
  ],
  key_source: "workspace",
  cached: false,
};

test("a probability reads as a whole percentage that never claims certainty it lacks", () => {
  assert.equal(percent(0.94), "94%");
  assert.equal(percent(0.999), "99%");
  assert.equal(percent(1), "100%");
  assert.equal(percent(0.004), "1%");
  assert.equal(percent(0), "0%");
  assert.equal(percent(Number.NaN), "0%");
  assert.equal(percent(7), "100%");
});

test("each reason and each advice has its own words, and an unknown reason still reads", () => {
  assert.equal(LAND_TITLE.green, "Nothing flagged");
  assert.equal(LAND_TITLE.amber, "Worth a look");
  assert.equal(LAND_TITLE.red, "Problem reported");
  assert.match(reasonText("tests_not_reported"), /no passing tests/);
  assert.match(reasonText("unresolved_failure"), /still failing/);
  assert.equal(reasonText("something_new"), "something new");
  const checks = [{ repo: "acme/app", pull_number: 7, head_sha: "c0ffee", status: "failure", failing_jobs: ["unit tests", "lint"] }];
  assert.equal(reasonText("ci_failed", [], checks), "Checks failed on the commit it delivers: unit tests, lint.");
  for (const id of ["ci_failed", "ci_running", "ci_workflows_differ"]) assert.match(reasonText(id), /[Cc]hecks .*\.$/, id);
  assert.equal(adviceBy({ provider: "maidan", model: "github-checks" }), "Checks on GitHub");
  assert.equal(adviceBy({ provider: "typesafe", model: "jev-1.13.0" }), "jev-1.13.0");
});

test("a reason that rests on an unsettled judgment says it is unclear, and a settled one keeps its sentence", () => {
  const j = (id: string, answer: "yes" | "no" | "unsettled") => ({ id, label: id, probability: answer === "yes" ? 0.9 : answer === "no" ? 0.05 : 0.5, answer, concern: true });
  const unclear: Record<string, string> = {
    unresolved_failure: "It is unclear whether something is still failing.",
    left_undone: "It is unclear whether part of the task was left undone.",
    asks_person: "It is unclear whether it asks a person a question first.",
    beyond_task: "It is unclear whether it changes something the task did not ask for.",
    changes_access: "It is unclear whether it changes sign-in or permissions.",
    deletes_data: "It is unclear whether it deletes stored data.",
    flags_risk: "It is unclear whether the agent warns about a risk.",
  };
  for (const [id, sentence] of Object.entries(unclear)) {
    assert.equal(reasonText(id, [j(id, "unsettled")]), sentence, id);
    // Settled yes, or no judgments to read: today's sentence.
    assert.equal(reasonText(id, [j(id, "yes")]), reasonText(id), id);
    assert.doesNotMatch(reasonText(id), /unclear/, id);
  }
  // Only the judgment behind the reason counts.
  assert.equal(reasonText("flags_risk", [j("changes_access", "unsettled"), j("flags_risk", "yes")]), "It carries a warning from the agent about a risk.");
  // Not shown done reads the same either way.
  assert.equal(reasonText("not_shown_done", [j("done", "unsettled")]), "It does not clearly show that the task was done.");
  assert.equal(reasonText("not_shown_done", [j("done", "no")]), "It does not clearly show that the task was done.");
  // The tests reason rests on two judgments.
  assert.equal(reasonText("tests_not_reported", [j("code_change", "yes"), j("tests_passed", "no")]), "The task asks for a code change, and no passing tests are reported.");
  assert.equal(reasonText("tests_not_reported", [j("code_change", "yes"), j("tests_passed", "unsettled")]), "The task asks for a code change, and it is unclear whether passing tests are reported.");
  assert.equal(reasonText("tests_not_reported", [j("code_change", "unsettled"), j("tests_passed", "no")]), "It is unclear whether the task asks for a code change, and no passing tests are reported.");
  assert.equal(reasonText("tests_not_reported", [j("code_change", "unsettled"), j("tests_passed", "unsettled")]), "It is unclear whether the task asks for a code change and whether passing tests are reported.");
});

test("a judgment reads as a statement with how sure the model is of that statement", () => {
  const [done, tests, risk] = advice.judgments;
  assert.equal(judgmentLine(done), "Does what the task asks, 94% sure");
  // 1.2% yes is a no the model is 99% sure of, never "1%".
  assert.equal(sureness(tests), "99% sure");
  assert.equal(judgmentLine(tests), "Reports no passing tests, 99% sure");
  assert.equal(sureness(risk), "unsure");
  assert.deepEqual([done, tests, risk].map(rowMark), ["clear", "concern", "unsure"]);
  // Unsettled, but the rules did not need it: no mark.
  assert.equal(rowMark({ ...risk, concern: false }), "clear");
  assert.equal(concernCount(advice), 2);
  // A server from before `reading` still reads, from the label and the answer.
  assert.equal(readingOf({ ...tests, reading: undefined }), "Reports passing tests: no");
});

test("advice is asked on the session route or the bearer route, with refresh only when asked for", async () => {
  const a = api([{ body: advice }]);
  const got = await a.api.advise("t1");
  assert.equal(got.kind, "ready");
  assert.equal(a.calls[0].url, "http://h/ui/api/threads/t1/land-gate/advice");
  assert.equal(a.calls[0].init?.method, "POST");
  assert.equal(a.calls[0].init?.body, "{}");
  const b = api([{ body: advice }], bearer);
  await b.api.advise("t1", true);
  assert.equal(b.calls[0].url, "http://h/threads/t1/land-gate/advice");
  assert.equal(b.calls[0].init?.body, JSON.stringify({ refresh: true }));
});

test("off, no key and no result are states, and a provider failure is an error that says the task is unchanged", async () => {
  assert.deepEqual(await api([{ status: 404 }]).api.advise("t"), { kind: "off" });
  assert.deepEqual(await api([{ status: 409, body: { detail: "this workspace has no TypeSafe key: store one" } }]).api.advise("t"), { kind: "no-key" });
  assert.deepEqual(await api([{ status: 409, body: { detail: "this task has no result yet" } }]).api.advise("t"), { kind: "none" });
  await assert.rejects(api([{ status: 502, body: { detail: "land-gate advisor unavailable" } }]).api.advise("t"), /The task is unchanged/);
});

test("the workspace key is set, cleared and read without ever being returned", async () => {
  const a = api([{ body: { enabled: true, key_source: "workspace", model: "jev-latest", host: "api.typesafe.ai" } }]);
  const set = await a.api.setKey("ws", "ts_key");
  assert.equal(set.key_source, "workspace");
  assert.equal(a.calls[0].url, "http://h/ui/api/workspaces/ws/land-gate/advisor");
  assert.equal(a.calls[0].init?.method, "PUT");
  assert.equal(a.calls[0].init?.body, JSON.stringify({ api_key: "ts_key", provider: "typesafe" }));
  assert.ok((a.calls[0].init?.headers as Record<string, string>)["Idempotency-Key"]);
  await a.api.clearKey("ws");
  assert.equal(a.calls[1].init?.method, "DELETE");
  assert.equal(a.calls[1].url, "http://h/ui/api/workspaces/ws/land-gate/advisor?provider=typesafe");
  // Another provider's key is set and cleared under its own name.
  await a.api.setKey("ws", "sk-key", "openai");
  assert.equal(a.calls[2].init?.body, JSON.stringify({ api_key: "sk-key", provider: "openai" }));
  // Cloudflare's token goes with the account it is for; no other key does.
  const cf = api([{ status: 200, body: { enabled: true } }]);
  await cf.api.setKey("ws", "cf-token", "cloudflare", "0123456789abcdef0123456789abcdef");
  assert.equal(cf.calls[0].init?.body, JSON.stringify({ api_key: "cf-token", provider: "cloudflare", account_id: "0123456789abcdef0123456789abcdef" }));
  await a.api.clearKey("ws", "google");
  assert.equal(a.calls[3].url, "http://h/ui/api/workspaces/ws/land-gate/advisor?provider=google");
  // A call may name who to ask; one that does not sends no provider.
  await a.api.advise("t1", false, "google");
  assert.equal(a.calls[4].init?.body, JSON.stringify({ provider: "google" }));
  await a.api.advise("t1", true);
  assert.equal(a.calls[5].init?.body, JSON.stringify({ refresh: true }));
  // A server from before the advisor answers 404: advice is simply off.
  assert.deepEqual(await api([{ status: 404 }]).api.status("ws"), { enabled: false });
  await assert.rejects(api([{ status: 400, body: { detail: "TypeSafe refused this key" } }]).api.setKey("ws", "bad"), /TypeSafe refused this key/);
});
