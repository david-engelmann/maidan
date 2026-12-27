import { renderSignedIn, withSession, type Route } from "./console-harness.tsx";
import { cleanup, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, expect, test, vi } from "vitest";
import { NeedsYou } from "../src/needs/NeedsYou.tsx";

vi.mock("motion/react", async () => {
  const React = await import("react");
  const drop = new Set(["layout", "initial", "animate", "exit", "transition", "drag", "dragConstraints", "dragElastic", "dragSnapToOrigin", "onDragEnd"]);
  const host = (tag: "li" | "div") => (props: Record<string, unknown>) => {
    const next: Record<string, unknown> = {};
    for (const [key, value] of Object.entries(props)) if (!drop.has(key)) next[key] = value;
    return React.createElement(tag, next);
  };
  return {
    AnimatePresence: ({ children }: { children: React.ReactNode }) => children,
    motion: { li: host("li"), div: host("div") },
    useReducedMotion: () => true,
  };
});

afterEach(() => cleanup());

const question = {
  id: "q1",
  thread_id: "t1",
  question: "Which schema?",
  why_now: "The migration runs next.",
  options: [{ label: "Move to v2", detail: "One day of work." }, { label: "Keep v1" }],
  links: ["https://example.com/plan"],
  draft: { to: "ops@example.com", text: "We move tonight.\nReply to stop it." },
  asked_by: "agent",
  asked_at: "2026-11-01T00:00:00Z",
};

const asked = (over: object = {}) => ({
  kind: "question",
  thread_id: "t1",
  summary: "Migrate: Which schema?",
  detail: "Which schema?",
  question,
  since: "2026-11-01T00:00:00Z",
  age_secs: 90,
  ...over,
});

/** The question's row, and what the page sent as an answer. */
async function open(item: object, status = 200) {
  const routes: Route[] = [
    { match: /\/members\/me\/waiting$/, body: () => ({ items: [item] }) },
    { match: /\/approval-gates$/, body: () => [] },
    { match: /\/threads\/t1\/question\/answer$/, method: "POST", status, body: () => (status === 200 ? question : { detail: "the question is already answered" }) },
  ];
  const router = withSession(routes);
  const sent: unknown[] = [];
  const fn: typeof router.fn = (url, init) => {
    if (String(url).endsWith("/question/answer")) sent.push(JSON.parse(String(init?.body)));
    return router.fn(url, init);
  };
  await renderSignedIn(
    <main id="main" tabIndex={-1}>
      <NeedsYou />
    </main>,
    fn,
  );
  const row = await waitFor(() => screen.getByRole("heading", { name: "Which schema?" }).closest("li"));
  if (!row) throw new Error("missing the question's row");
  return { row, sent };
}

test("a question shows why, what would be sent and to whom, and the recommended option first", async () => {
  const { row } = await open(asked());
  const options = within(within(row).getByRole("list", { name: "Ways to answer" })).getAllByRole("listitem");
  expect(options.map((o) => within(o).getByRole("button").textContent)).toEqual(["Move to v2", "Keep v1"]);
  expect(options[0].textContent).toContain("The agent recommends this.");
  expect(options[1].textContent).not.toContain("recommends");
  expect(row.textContent).toContain("The migration runs next.");
  expect(row.textContent).toContain("Draft, not sent. To ops@example.com");
  expect(row.textContent).toContain("We move tonight.\nReply to stop it.");
  const link = within(row).getByRole("link", { name: "https://example.com/plan" });
  expect(link.getAttribute("rel")).toBe("noreferrer noopener");
});

test("one click answers", async () => {
  const user = userEvent.setup();
  const { row, sent } = await open(asked());
  await user.click(within(row).getByRole("button", { name: "Keep v1" }));
  await waitFor(() => expect(row.textContent).toContain("Answered: Keep v1"));
  expect(sent).toEqual([{ question_id: "q1", option: 1 }]);
});

test("a person answers in their own words, never in none", async () => {
  const user = userEvent.setup();
  const { row, sent } = await open(asked());
  await user.click(within(row).getByRole("button", { name: "Answer in your own words" }));
  const send = within(row).getByRole("button", { name: "Send answer" });
  expect((send as HTMLButtonElement).disabled).toBe(true);
  expect((within(row).getByRole("button", { name: "Keep v1" }) as HTMLButtonElement).disabled).toBe(true);
  await user.type(within(row).getByRole("textbox"), "neither, ask Sam");
  await user.click(send);
  await waitFor(() => expect(row.textContent).toContain("Answered ✓"));
  expect(sent).toEqual([{ question_id: "q1", text: "neither, ask Sam" }]);
});

test("an answer the server refuses says so and is not shown as given", async () => {
  const user = userEvent.setup();
  const { row } = await open(asked(), 409);
  await user.click(within(row).getByRole("button", { name: "Move to v2" }));
  await waitFor(() => expect(within(row).getByRole("alert").textContent).toContain("already answered"));
  expect(row.textContent).not.toContain("Answered:");
});

test("a question that is a line of text is answered in the thread", async () => {
  const { row } = await open(asked({ question: undefined }));
  expect(within(row).getByRole("link", { name: "Answer in the thread" })).toBeTruthy();
  expect(within(row).queryByRole("list", { name: "Ways to answer" })).toBeNull();
});
