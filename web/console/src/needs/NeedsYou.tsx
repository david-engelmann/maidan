// Needs you, iPhone first: one column of large cards, the actions at the
// bottom of each card where a thumb reaches. A swipe right starts the yes,
// a swipe left the no; both stop at a confirm or a note, and every swipe has
// a button that does the same thing.
import { AnimatePresence, motion, useReducedMotion, type PanInfo } from "motion/react";
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import {
  NOTE_ASK,
  NeedsApi,
  approvedLine,
  evidenceItems,
  groupNeeds,
  kindLabel,
  modelRequestLine,
  needKey,
  shortHash,
  splitBlocked,
  splitQuestion,
  waitingFor,
  type Ask,
  type EvidenceItem,
  type PacketRead,
  type GateView,
  type ConfirmLink,
  parseConfirmLink,
  type Need,
  type RowState,
} from "../core/needs.ts";
import type { ThreadQuestion } from "../core/api.gen.ts";
import { convHash } from "../core/threads.ts";
import { say, sayError } from "../core/notices.ts";
import { useNeeds } from "../hooks/useNeeds.ts";
import { useSession } from "../hooks/useSession.ts";
import { Icon } from "../shell/icons.tsx";
import { ReviewContext } from "./ReviewContext.tsx";
import { LoadError } from "../shell/LoadError";

/** Keys typed into a field, or with a modifier, are not shortcuts. */
function notShortcut(e: KeyboardEvent): boolean {
  if (e.metaKey || e.ctrlKey || e.altKey || e.repeat || document.querySelector("[aria-modal='true']")) return true;
  const t = e.target as HTMLElement | null;
  return Boolean(t && (t.isContentEditable || /^(INPUT|TEXTAREA|SELECT)$/.test(t.tagName)));
}

const SWIPE = 96;

/** The need control that last had focus, so a redraw can put it back. */
type NeedSpot = { key: string; control: string; el: HTMLElement | null; armed: boolean };
let needSpot: NeedSpot | null = null;

function focusLost(): boolean {
  const active = document.activeElement;
  return !active || active === document.body || active === document.documentElement;
}

function rememberNeedFocus(event: FocusEvent): void {
  const target = event.target instanceof Element ? event.target : null;
  if (!target) return;
  const controlEl = target.closest<HTMLElement>("[data-need-control]");
  const key = controlEl?.closest("[data-need-key]")?.getAttribute("data-need-key");
  const control = controlEl?.getAttribute("data-need-control");
  if (key && control && controlEl) {
    needSpot = { key, control, el: controlEl, armed: true };
    return;
  }
  // Body receives focus when the focused control unmounts. If that control is
  // still in the document, the person left it on purpose.
  if (target === document.body || target === document.documentElement) {
    if (needSpot?.el?.isConnected) needSpot = { ...needSpot, armed: false };
    return;
  }
  if (!target.closest("[data-need-key]")) needSpot = needSpot ? { ...needSpot, armed: false } : null;
}

function focusCaughtUp(): void {
  const main = document.getElementById("main");
  const title = document.getElementById("needs-title");
  const target = main instanceof HTMLElement ? main : title;
  if (target instanceof HTMLElement) target.focus();
}

function focusables(root: ParentNode): HTMLButtonElement[] {
  return [...root.querySelectorAll<HTMLButtonElement>(".need-actions button")].filter((b) => !b.disabled);
}

function clock(ms: number): string {
  const d = new Date(ms);
  return `${String(d.getHours()).padStart(2, "0")}:${String(d.getMinutes()).padStart(2, "0")}`;
}

export function NeedsYou() {
  const { session, store } = useSession();
  const api = useMemo(
    () =>
      new NeedsApi(
        (url, init) => fetch(url, init),
        () => store.getSnapshot().credentials,
        () => store.getSnapshot().mode,
      ),
    [store],
  );
  const { data, refresh } = useNeeds(session, api);
  const room = session.status === "signed-in" ? `${session.workspaceId ?? ""}:${session.memberId ?? ""}` : "";
  // Read the signed link once, then drop it from the address bar so the
  // token does not linger in history or get shared by a copied URL.
  // A link followed while this screen is already open arrives as a hashchange.
  const [link, setLink] = useState(() => parseConfirmLink(window.location.hash));
  useEffect(() => {
    const read = () => {
      const next = parseConfirmLink(window.location.hash);
      if (next) setLink(next);
    };
    window.addEventListener("hashchange", read);
    return () => window.removeEventListener("hashchange", read);
  }, []);
  useEffect(() => {
    if (link) window.history.replaceState(null, "", `${window.location.pathname}${window.location.search}#/needs`);
  }, [link]);
  // A row with an answer in flight or on screen stays until it is done,
  // even when a live refresh has already dropped it from the list.
  const [held, setHeld] = useState<Map<string, Need>>(new Map());
  const hold = useCallback((it: Need, on: boolean) => {
    setHeld((h) => {
      const n = new Map(h);
      if (on) n.set(needKey(it), it);
      else n.delete(needKey(it));
      return n;
    });
  }, []);

  const shown = useMemo(() => {
    const keys = new Set(data.items.map(needKey));
    return [...data.items, ...[...held.values()].filter((it) => !keys.has(needKey(it)))];
  }, [data.items, held]);
  const { groups, headings } = useMemo(() => groupNeeds(shown), [shown]);
  // The row under review: the wide layout shows it in the right pane, and
  // a and r act on it. When it leaves, the row that took its place is next.
  const order = useMemo(() => groups.flatMap((g) => g.items.map(needKey)), [groups]);
  const [sel, setSel] = useState<string | null>(null);
  const [lastIdx, setLastIdx] = useState(0);
  const [seenRoom, setSeenRoom] = useState(room);
  if (seenRoom !== room) {
    setSeenRoom(room);
    setHeld(new Map());
    setSel(null);
    setLastIdx(0);
  }
  const selected = sel !== null && order.includes(sel) ? sel : (order[Math.min(lastIdx, order.length - 1)] ?? null);
  const selIdx = selected ? order.indexOf(selected) : -1;
  if (selIdx >= 0 && selIdx !== lastIdx) setLastIdx(selIdx);
  const pick = useCallback((key: string) => {
    setSel(key);
    const li = document.querySelector<HTMLElement>(`[data-need-key="${CSS.escape(key)}"]`);
    li?.querySelector<HTMLElement>(".need-pick")?.focus({ preventScroll: true });
    li?.scrollIntoView?.({ block: "nearest" });
  }, []);
  // After an answer, move on to the next item, or the one above at the end.
  // Only when focus was in the row that was answered, or has already fallen away.
  const advance = useCallback(
    (key: string) => {
      const i = order.indexOf(key);
      const next = order[i + 1] ?? order[i - 1];
      const active = document.activeElement;
      const row = document.querySelector(`[data-need-key="${CSS.escape(key)}"]`);
      const inside = !!row && active instanceof Node && row.contains(active);
      if (!inside && !focusLost()) return;
      if (next && next !== key) pick(next);
      else if (focusLost()) row?.querySelector<HTMLElement>(".need-pick")?.focus();
    },
    [order, pick],
  );
  useEffect(() => {
    document.addEventListener("focusin", rememberNeedFocus);
    return () => {
      document.removeEventListener("focusin", rememberNeedFocus);
      needSpot = null;
    };
  }, []);
  // j and k walk the queue; the review pane follows.
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if ((e.key !== "j" && e.key !== "k") || notShortcut(e) || !order.length) return;
      const i = selected ? order.indexOf(selected) : -1;
      const n = order[Math.max(0, Math.min(order.length - 1, i + (e.key === "j" ? 1 : -1)))];
      e.preventDefault();
      if (n) pick(n);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [order, selected, pick]);

  if (session.status === "loading") return <p className="muted">Checking your sign-in…</p>;

  return (
    <div className="needs">
      {link ? <ConfirmPanel api={api} link={link} workspaceId={session.workspaceId} onDone={() => { setLink(null); void refresh(); }} /> : null}
      <h2 id="needs-title" className="visually-hidden" tabIndex={-1}>Needs you</h2>
      {/* Empty says so once, in the caught-up card; the count is only for a list. */}
      {data.status === "ready" && shown.length > 0 && <p className="needs-count">{`${shown.length} waiting on you`}</p>}
      {data.staleSince !== null && (
        <p className="needs-stale" role="status">
          {data.error ?? `Could not reach the server. Showing what was loaded at ${clock(data.staleSince)}. Reconnecting…`}
        </p>
      )}
      {data.status === "loading" && (
        <div className="needs-loading" role="status" aria-label="Loading what needs you">
          <span className="skeleton row-sk" />
          <span className="skeleton row-sk" />
          <span className="skeleton row-sk" />
        </div>
      )}
      {data.status === "error" && (
        <LoadError message={data.error ?? "Could not load what needs you."} onRetry={() => void refresh()} />
      )}
      {data.status === "ready" && !shown.length && (
        <div className="needs-empty caught-up" role="status">
          <span className="caught-mark"><Icon name="check" /></span>
          <p className="caught-title">All caught up</p>
          <p>No reviews, approvals, blocks or questions are waiting on you.</p>
        </div>
      )}
      {groups.map((g) => (
        <div key={g.id} className="needs-group" role="group" aria-label={g.label}>
          {headings && <h3 className="mono needs-group-head">{g.label}</h3>}
          <ul className="needs-list">
            <AnimatePresence initial={false}>
              {g.items.map((it) => (
                <NeedRow
                  key={needKey(it)}
                  item={it}
                  primary={it === shown[0]}
                  selected={needKey(it) === selected}
                  onSelect={() => setSel(needKey(it))}
                  onAdvance={() => advance(needKey(it))}
                  gate={it.gate_id ? data.gates.get(it.gate_id) : undefined}
                  me={session.memberId}
                  api={api}
                  hold={hold}
                  onSettled={refresh}
                />
              ))}
            </AnimatePresence>
          </ul>
        </div>
      ))}
    </div>
  );
}

type RowProps = {
  item: Need;
  primary: boolean;
  selected: boolean;
  onSelect: () => void;
  onAdvance: () => void;
  gate: GateView | undefined;
  me: string | null;
  api: NeedsApi;
  hold: (it: Need, on: boolean) => void;
  onSettled: () => Promise<void>;
};

/** What the row says above its buttons. */
function rowText(it: Need, gate: GateView | undefined): { title: string; lines: string[] } {
  if (it.kind === "blocked") {
    const b = splitBlocked(it.summary);
    return { title: b.title, lines: [b.why] };
  }
  if (it.kind === "question") {
    const q = splitQuestion(it);
    return { title: q.question, lines: [`on ${q.title}`] };
  }
  if (it.kind === "open_gate") {
    const lines: string[] = [];
    const asked = modelRequestLine(gate?.model_request);
    if (asked) lines.push(asked);
    if (gate?.gate.prompt && gate.gate.prompt !== it.summary) lines.push(gate.gate.prompt);
    return { title: it.summary, lines };
  }
  return { title: it.summary, lines: it.kind === "unassigned_review" ? ["no reviewer named"] : [] };
}

const SENDING: Record<Ask, string> = {
  approve: "Approving…",
  approve_note: "Approving…",
  request_changes: "Sending back…",
  accept: "Approving…",
  decline: "Declining…",
  unblock: "Unblocking…",
  close: "Closing…",
  answer: "Sending your answer…",
};

const CONFIRM: Partial<Record<Ask, string>> = {
  approve: "Approve this work?",
  accept: "Approve this request?",
  unblock: "Unblock this task?",
  close: "Close this task?",
};

function NeedRow({ item, primary, selected, onSelect, onAdvance, gate, me, api, hold, onSettled }: RowProps) {
  const reduce = Boolean(useReducedMotion());
  const [state, setState] = useState<RowState>({ phase: "idle" });
  const [note, setNote] = useState("");
  // The packet this row shows. Approve signs its root and nothing else. A read
  // counts only for the task and the try it was made for, so a retry shows
  // "loading" again and a late answer from an older try never lands.
  const [attempt, setAttempt] = useState(0);
  const [evidence, setEvidence] = useState<{ tid: string; attempt: number; packet: PacketRead; items: EvidenceItem[] | null } | null>(null);
  const [owner, setOwner] = useState<{ owns: boolean; required: number | null }>({ owns: false, required: null });
  const tid = item.thread_id ?? null;
  const isReview = item.kind === "review_request" || item.kind === "unassigned_review";
  const noteRef = useRef<HTMLTextAreaElement | null>(null);
  const rowRef = useRef<HTMLLIElement | null>(null);
  const triggerRef = useRef<HTMLElement | null>(null);
  // The control name, not the element: the action row unmounts while a note
  // or confirm is open, so the button that was clicked is no longer connected.
  const triggerControlRef = useRef<string | null>(null);
  const pendingRestore = useRef(false);
  const prevPhaseRef = useRef<RowState["phase"]>(state.phase);

  const current = evidence && evidence.tid === tid && evidence.attempt === attempt ? evidence : null;
  const packet = current?.packet ?? null;
  const items = current?.items ?? null;

  // A review can only be approved against the evidence it was handed, and
  // the person approving sees that evidence first.
  useEffect(() => {
    if (!isReview || !tid) return;
    let live = true;
    void (async () => {
      const read = await api.reviewPacket(tid);
      if (!live) return;
      setEvidence({ tid, attempt, packet: read, items: null });
      if (read.state !== "ready") return;
      const shas = read.packet.manifest?.artifacts ?? [];
      const [links, metas] = await Promise.all([api.threadLinks(tid), Promise.all(shas.map((sha) => api.artifactMeta(sha)))]);
      if (live) setEvidence({ tid, attempt, packet: read, items: evidenceItems(read.packet, new Map(shas.map((sha, i) => [sha, metas[i]])), links) });
    })();
    return () => {
      live = false;
    };
  }, [api, tid, isReview, attempt]);

  useEffect(() => {
    if (!isReview || !tid || item.kind !== "unassigned_review" || !me) return;
    let live = true;
    void Promise.all([api.ownerOf(tid), api.reviewStatus(tid)]).then(([o, rs]) => {
      if (live) setOwner({ owns: o === me, required: rs ? rs.required_count : null });
    });
    return () => {
      live = false;
    };
  }, [api, tid, isReview, item.kind, me]);

  const root = packet?.state === "ready" ? packet.packet.evidence_root : null;

  // A finished row leaves on its own; one that can still close the task waits.
  useEffect(() => {
    if (state.phase !== "done" || state.closable || state.pending) return;
    const t = setTimeout(() => {
      hold(item, false);
      void onSettled();
    }, 1200);
    return () => clearTimeout(t);
  }, [state, hold, item, onSettled]);

  // Once answered, the pane moves on to the next item, before paint, so focus
  // never settles on the document body when the confirm controls unmount.
  const answered = state.phase === "done" && !state.closable && !state.pending;
  useLayoutEffect(() => {
    if (answered && selected) onAdvance();
  }, [answered]); // eslint-disable-line react-hooks/exhaustive-deps

  const question = item.question ?? null;
  const busy = state.phase === "sending" || state.phase === "done";
  const ownerOnly = item.kind === "unassigned_review" && owner.owns;

  const run = useCallback(
    async (ask: Ask, words: string, option?: number) => {
      hold(item, true);
      // An approval shows as done at once and is put back if the server says no.
      const optimistic = ask === "approve" || ask === "approve_note";
      setState(optimistic ? { phase: "done", text: "Approved ✓", tone: "ok", closable: false, pending: true } : { phase: "sending", ask });
      try {
        if (ask === "approve" || ask === "approve_note") {
          if (!tid) throw new Error("This review has no task");
          await api.review(tid, "approve", words, root);
          const rs = await api.reviewStatus(tid);
          setState({ phase: "done", text: approvedLine(rs), tone: "ok", closable: Boolean(rs?.approvals_met) });
          say("Approved");
        } else if (ask === "request_changes") {
          if (!tid) throw new Error("This review has no task");
          await api.review(tid, "request_changes", words, null);
          setState({ phase: "done", text: "Sent back ✓", tone: "no", closable: false });
          say("Sent back");
        } else if (ask === "accept" || ask === "decline") {
          if (!gate) throw new Error("This approval is no longer pending");
          await api.answerGate(gate, ask, words);
          setState({ phase: "done", text: ask === "accept" ? "Approved ✓" : "Declined", tone: ask === "accept" ? "ok" : "no", closable: false });
          say(ask === "accept" ? "Approved" : "Declined");
        } else if (ask === "unblock") {
          if (!tid) throw new Error("This block has no task");
          await api.unblock(tid);
          setState({ phase: "done", text: "Unblocked ✓", tone: "ok", closable: false });
          say("Unblocked");
        } else if (ask === "close") {
          if (!tid) throw new Error("This review has no task");
          await api.close(tid);
          setState({ phase: "done", text: "Closed ✓", tone: "ok", closable: false });
          say("Task closed");
        } else if (ask === "answer") {
          if (!question) throw new Error("This question is no longer open");
          await api.answerQuestion(question, option === undefined ? { text: words } : { option });
          setState({ phase: "done", text: option === undefined ? "Answered ✓" : `Answered: ${question.options[option].label}`, tone: "ok", closable: false });
          say("Answered");
        }
        setNote("");
      } catch (e) {
        setState({ phase: "error", message: e instanceof Error ? e.message : "That did not go through" });
        sayError(e, "That did not go through");
      }
    },
    [api, gate, hold, item, question, root, tid],
  );

  const start = useCallback(
    (ask: Ask, from?: HTMLElement | null) => {
      if (busy) return;
      const root = rowRef.current;
      const clicked = from && from.getAttribute("data-need-control") && from.getAttribute("data-need-control") !== "pick" ? from : null;
      const askBtn = root?.querySelector<HTMLElement>(`[data-need-control="${CSS.escape(ask)}"]`);
      const active = document.activeElement;
      const activeBtn = active instanceof HTMLElement && root?.contains(active) ? active : null;
      triggerRef.current = clicked ?? askBtn ?? activeBtn;
      const activeControl = activeBtn?.dataset.needControl;
      triggerControlRef.current =
        clicked?.dataset.needControl
        ?? (activeControl && activeControl !== "pick" ? activeControl : null)
        ?? askBtn?.getAttribute("data-need-control")
        ?? null;
      if (ask === "approve_note" || ask === "request_changes" || ask === "decline" || ask === "answer") setState({ phase: "note", ask });
      else setState({ phase: "confirm", ask });
    },
    [busy],
  );

  const cancel = useCallback(() => {
    pendingRestore.current = true;
    setState({ phase: "idle" });
    setNote("");
    hold(item, false);
  }, [hold, item]);

  const restoreTrigger = useCallback(() => {
    const root = rowRef.current;
    if (!root) return;
    // The opener unmounted with the action row. Its control name finds the
    // button that replaced it; the stored element is only a fallback.
    const ctrl = triggerControlRef.current;
    if (ctrl) {
      const next = root.querySelector<HTMLElement>(`[data-need-control="${CSS.escape(ctrl)}"]`);
      if (next && !(next instanceof HTMLButtonElement && next.disabled)) {
        next.focus();
        return;
      }
    }
    const trigger = triggerRef.current;
    if (trigger?.isConnected && !(trigger instanceof HTMLButtonElement && trigger.disabled)) {
      trigger.focus();
      if (document.activeElement === trigger) return;
    }
    const btn = focusables(root)[0] ?? root.querySelector<HTMLElement>(".need-pick");
    btn?.focus();
  }, []);

  // Confirm and note replace the action row. A phase change always moves
  // focus onto the new primary control, even when the queue pick stayed
  // mounted and focused. A same-phase redraw (a refresh, or evidence
  // arriving) leaves focus where it is, and only puts it back when that
  // redraw dropped it on the document. Cancel or Escape returns it to the
  // control that opened the phase.
  useLayoutEffect(() => {
    const root = rowRef.current;
    const phaseChanged = prevPhaseRef.current !== state.phase;
    prevPhaseRef.current = state.phase;
    if (!root) return;
    if (pendingRestore.current && state.phase === "idle") {
      pendingRestore.current = false;
      restoreTrigger();
      return;
    }
    if (phaseChanged && state.phase === "confirm") {
      root.querySelector<HTMLElement>(".need-confirm .btn.go")?.focus();
      return;
    }
    if (phaseChanged && state.phase === "note") {
      noteRef.current?.focus();
      return;
    }
    if (phaseChanged && state.phase === "error") {
      root.querySelector<HTMLElement>(".need-error button")?.focus();
      return;
    }
    if (!focusLost()) return;
    if (state.phase === "confirm") {
      root.querySelector<HTMLElement>(".need-confirm .btn.go")?.focus();
      return;
    }
    if (state.phase === "note") {
      noteRef.current?.focus();
      return;
    }
    if (state.phase === "error") {
      root.querySelector<HTMLElement>(".need-error button")?.focus();
      return;
    }
    if (state.phase !== "idle") return;
    const spot = needSpot;
    const key = needKey(item);
    if (!spot?.armed || spot.key !== key) return;
    root.querySelector<HTMLElement>(`[data-need-control="${CSS.escape(spot.control)}"]`)?.focus();
  });

  // When this row leaves and focus was inside it, follow the selection, or
  // the caught-up message when it was the last row. A microtask lets a strict
  // remount put the row back before we move.
  useLayoutEffect(() => {
    const key = needKey(item);
    return () => {
      queueMicrotask(() => {
        const spot = needSpot;
        if (!spot?.armed || spot.key !== key || !focusLost()) return;
        if (document.querySelector(`[data-need-key="${CSS.escape(key)}"]`)) return;
        const selectedPick = document.querySelector<HTMLElement>(".need.selected .need-pick");
        const selectedKey = selectedPick?.closest("[data-need-key]")?.getAttribute("data-need-key");
        if (selectedPick && selectedKey && selectedKey !== key) {
          selectedPick.focus();
          return;
        }
        const next = [...document.querySelectorAll<HTMLElement>(".need-pick")].find((el) => el.closest("[data-need-key]")?.getAttribute("data-need-key") !== key);
        if (next) {
          next.focus();
          return;
        }
        if (document.querySelector(".needs-empty")) focusCaughtUp();
      });
    };
  }, [item]);

  useEffect(() => {
    if (state.phase !== "confirm" && state.phase !== "note") return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== "Escape" || e.metaKey || e.ctrlKey || e.altKey) return;
      e.preventDefault();
      cancel();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [state.phase, cancel]);

  // The yes and the no a swipe stands for, when the row has them.
  const yes: Ask | null =
    item.kind === "open_gate" ? (gate ? "accept" : null) : item.kind === "blocked" ? "unblock" : isReview && !ownerOnly && root && items ? "approve" : null;
  const no: Ask | null = item.kind === "open_gate" ? (gate ? "decline" : null) : isReview ? "request_changes" : null;

  const onDragEnd = (_e: unknown, info: PanInfo) => {
    if (info.offset.x > SWIPE && yes) start(yes);
    else if (info.offset.x < -SWIPE && no) start(no);
  };

  const { title, lines } = rowText(item, gate);
  const label = kindLabel(item.kind);
  // a approves and r sends back the selected row, as its buttons would.
  const keyYes: Ask | null = state.phase !== "idle" ? null : isReview && !ownerOnly ? (root && items ? "approve" : null) : item.kind === "open_gate" && gate ? "accept" : null;
  const keyNo: Ask | null = state.phase !== "idle" ? null : isReview ? "request_changes" : item.kind === "open_gate" && gate ? "decline" : null;
  useEffect(() => {
    if (!selected || (!keyYes && !keyNo)) return;
    const onKey = (e: KeyboardEvent) => {
      if (notShortcut(e)) return;
      // Focus inside another row means that row is being worked, not this one.
      const row = e.target instanceof Element ? e.target.closest(".need") : null;
      if (row && !row.classList.contains("selected")) return;
      const ask = e.key === "a" ? keyYes : e.key === "r" ? keyNo : null;
      if (!ask) return;
      e.preventDefault();
      start(ask);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [selected, keyYes, keyNo, start]);
  const canSwipe = !reduce && state.phase === "idle" && Boolean(yes || no);

  return (
    <motion.li
      ref={rowRef}
      layout={!reduce}
      className={`need ${primary ? "primary" : ""} ${selected ? "selected" : ""} need-${item.kind} phase-${state.phase}`}
      data-kind={item.kind}
      data-thread-id={tid ?? undefined}
      data-need-key={needKey(item)}
      initial={reduce ? false : { opacity: 0, y: 8 }}
      animate={{ opacity: 1, y: 0 }}
      transition={reduce ? { duration: 0 } : undefined}
      exit={reduce ? { opacity: 0, transition: { duration: 0 } } : { opacity: 0, x: state.phase === "done" && state.tone === "no" ? -40 : 40, transition: { duration: 0.38 } }}
    >
      <button type="button" className="need-pick" data-need-control="pick" aria-current={selected ? "true" : undefined} onClick={onSelect} onFocus={onSelect}>
        <span className="need-pick-title">{title}</span>
        <span className={`need-pick-age ${item.overdue ? "overdue" : ""}`}>{waitingFor(item.age_secs)}</span>
        <span className={`need-pick-kind kind-${item.kind}`}>{label}</span>
      </button>
      {canSwipe && (
        <div className="need-under" aria-hidden="true">
          <span className="yes">{yes ? (yes === "unblock" ? "Unblock" : "Approve") : ""}</span>
          <span className="no">{no ? (no === "decline" ? "Decline" : "Send back") : ""}</span>
        </div>
      )}
      <motion.div
        className="need-card"
        tabIndex={-1}
        drag={canSwipe ? "x" : false}
        dragConstraints={{ left: 0, right: 0 }}
        dragElastic={0.5}
        dragSnapToOrigin
        onDragEnd={onDragEnd}
      >
        <p className="need-meta">
          <span className={`need-kind kind-${item.kind}`}>{label}</span>
          <span className={item.overdue ? "overdue" : ""}>{waitingFor(item.age_secs)}</span>
        </p>
        <h3 className="need-title">{title}</h3>
        {lines.map((l) => (
          <p key={l} className="need-line">{l}</p>
        ))}
        {question && <QuestionBlock question={question} pick={state.phase === "idle" ? (i) => void run("answer", "", i) : null} />}
        {isReview && tid && <EvidenceBlock read={packet} items={items} retry={() => setAttempt((a) => a + 1)} />}
        {isReview && tid && selected && <ReviewContext tid={tid} shas={packet?.state === "ready" ? (packet.packet.manifest?.artifacts ?? []) : []} />}
        {isReview && tid && <a className="ev-open" href={convHash({ kind: "task", id: tid })}>Open full thread</a>}
        {ownerOnly && owner.required !== 0 && <p className="need-line warn">Your approval does not count on your own task: name a reviewer.</p>}

        <div className="need-state" aria-live="polite">
          {state.phase === "confirm" && (
            <div className="need-confirm">
              <p>{CONFIRM[state.ask]}</p>
              <div className="need-actions">
                <button type="button" className="btn" onClick={cancel}>Cancel</button>
                <button type="button" className="btn go" data-need-control="confirm-go" onClick={() => void run(state.ask, "")}>
                  {state.ask === "unblock" ? "Unblock" : state.ask === "close" ? "Close task" : "Approve"}
                </button>
              </div>
            </div>
          )}
          {state.phase === "note" && (
            <form
              className="need-note"
              onSubmit={(e) => {
                e.preventDefault();
                if (NOTE_ASK[state.ask].required && !note.trim()) return;
                void run(state.ask, note);
              }}
            >
              <label htmlFor={`note-${needKey(item)}`}>{NOTE_ASK[state.ask].prompt}</label>
              <textarea id={`note-${needKey(item)}`} ref={noteRef} rows={3} value={note} onChange={(e) => setNote(e.target.value)} />
              <div className="need-actions">
                <button type="button" className="btn" onClick={cancel}>Cancel</button>
                <button type="submit" className={`btn ${state.ask === "approve_note" || state.ask === "answer" ? "go" : "stop"}`} disabled={NOTE_ASK[state.ask].required && !note.trim()}>
                  {NOTE_ASK[state.ask].send}
                </button>
              </div>
            </form>
          )}
          {state.phase === "sending" && <p className="need-sending">{SENDING[state.ask]}</p>}
          {state.phase === "done" && (
            <div className={`need-done tone-${state.tone}`}>
              <p>{state.text}</p>
              {state.closable && (
                <div className="need-actions">
                  <button type="button" className="btn" onClick={() => { hold(item, false); void onSettled(); }}>Later</button>
                  <button type="button" className="btn go" onClick={() => void run("close", "")}>Close task</button>
                </div>
              )}
            </div>
          )}
          {state.phase === "error" && (
            <div className="need-error" role="alert">
              <p>{state.message}</p>
              <button type="button" className="btn" onClick={cancel}>OK</button>
            </div>
          )}
        </div>

        {state.phase === "idle" && (
          <div className="need-actions">
            {isReview && !ownerOnly && (
              <>
                <button type="button" className="btn text" data-need-control="approve_note" disabled={!root || !items} onClick={(e) => start("approve_note", e.currentTarget)}>Add a note</button>
                <button type="button" className="btn" data-need-control="request_changes" aria-keyshortcuts="r" title="Send back (R)" onClick={(e) => start("request_changes", e.currentTarget)}>Send back<kbd className="kbd-hint" aria-hidden="true">R</kbd></button>
                <button type="button" className="btn go" data-need-control="approve" aria-keyshortcuts="a" title="Approve (A)" disabled={!root || !items} onClick={(e) => start("approve", e.currentTarget)}>Approve<kbd className="kbd-hint" aria-hidden="true">A</kbd></button>
              </>
            )}
            {ownerOnly && (
              <>
                <button type="button" className="btn" data-need-control="request_changes" aria-keyshortcuts="r" title="Send back (R)" onClick={(e) => start("request_changes", e.currentTarget)}>Send back<kbd className="kbd-hint" aria-hidden="true">R</kbd></button>
                {owner.required === 0 && <button type="button" className="btn go" data-need-control="close" onClick={(e) => start("close", e.currentTarget)}>Close without review</button>}
              </>
            )}
            {item.kind === "open_gate" &&
              (gate ? (
                <>
                  <button type="button" className="btn stop" data-need-control="decline" aria-keyshortcuts="r" title="Decline (R)" onClick={(e) => start("decline", e.currentTarget)}>Decline<kbd className="kbd-hint" aria-hidden="true">R</kbd></button>
                  <button type="button" className="btn go" data-need-control="accept" aria-keyshortcuts="a" title="Approve (A)" onClick={(e) => start("accept", e.currentTarget)}>Approve<kbd className="kbd-hint" aria-hidden="true">A</kbd></button>
                </>
              ) : tid ? (
                <a className="btn" href={convHash({ kind: "task", id: tid })}>Open the thread</a>
              ) : null)}
            {item.kind === "blocked" && <button type="button" className="btn go" data-need-control="unblock" onClick={(e) => start("unblock", e.currentTarget)}>Unblock</button>}
            {question && <button type="button" className="btn" data-need-control="answer" onClick={(e) => start("answer", e.currentTarget)}>Answer in your own words</button>}
            {item.kind === "question" && tid && (
              <a className={question ? "btn text" : "btn go"} href={convHash({ kind: "task", id: tid })}>{question ? "Open the thread" : "Answer in the thread"}</a>
            )}
          </div>
        )}
      </motion.div>
    </motion.li>
  );
}

/**
 * An agent's question: why it is asked now, what to read, what would be sent
 * and to whom, and one button for each way to answer. A link shows its whole
 * address, because an agent wrote it.
 */
function QuestionBlock({ question, pick }: { question: ThreadQuestion; pick: ((option: number) => void) | null }) {
  return (
    <div className="need-question">
      <p className="need-line">{question.why_now}</p>
      {question.links?.map((href) => (
        <a key={href} className="q-link" href={href} target="_blank" rel="noreferrer noopener">{href}</a>
      ))}
      {question.draft && (
        <figure className="q-draft">
          <figcaption>Draft, not sent. To <strong>{question.draft.to}</strong></figcaption>
          <blockquote>{question.draft.text}</blockquote>
        </figure>
      )}
      <ul className="q-options" aria-label="Ways to answer">
        {question.options.map((o, i) => (
          <li key={o.label}>
            <button type="button" className={`btn ${i === 0 ? "go" : ""}`} data-need-control={`option-${i}`} disabled={!pick} onClick={() => pick?.(i)}>
              {o.label}
            </button>
            {(i === 0 || o.detail) && (
              <p>
                {i === 0 && <strong>The agent recommends this. </strong>}
                {o.detail}
              </p>
            )}
          </li>
        ))}
      </ul>
    </div>
  );
}

function ConfirmPanel({ api, link, workspaceId, onDone }: { api: NeedsApi; link: ConfirmLink; workspaceId: string | null; onDone: () => void }) {
  const [gate, setGate] = useState<GateView | null | "loading">("loading");
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  useEffect(() => {
    let live = true;
    void (workspaceId ? api.gates(workspaceId) : Promise.resolve(new Map<string, GateView>())).then((m) => {
      if (live) setGate(m.get(link.gateId) ?? null);
    });
    return () => {
      live = false;
    };
  }, [api, link.gateId, workspaceId]);
  const confirm = async () => {
    setBusy(true);
    setErr(null);
    try {
      await api.confirmLink(link);
      say("Approval confirmed");
      onDone();
    } catch (e) {
      setErr(e instanceof Error ? e.message : "Could not confirm");
    } finally {
      setBusy(false);
    }
  };
  const model = gate && gate !== "loading" ? modelRequestLine(gate.model_request) : null;
  return (
    <div className="card confirm-link" role="region" aria-label="Confirm an approval">
      <h2>Confirm this approval</h2>
      {gate === "loading" ? <p className="muted">Looking up the gate…</p> : gate ? <p>{gate.gate.prompt || "An approval gate"}</p> : <p className="muted">This gate is not pending in this workspace. It may already be answered.</p>}
      {model ? <p className="muted small">{model}</p> : null}
      {err ? <p className="err small" role="alert">{err}</p> : null}
      <div className="edit-actions">
        <button className="button steel" disabled={busy || gate === null} onClick={() => void confirm()}>Confirm</button>
        <button className="button ghost" disabled={busy} onClick={onDone}>Not now</button>
      </div>
    </div>
  );
}

/**
 * What an approval signs, shown before Approve: the evidence root, the
 * server's self-reported-only warning, each item with its tier, and a way to
 * the result and the transcript.
 */
function EvidenceBlock({ read, items, retry }: { read: PacketRead | null; items: EvidenceItem[] | null; retry: () => void }) {
  if (!read || (read.state === "ready" && !items))
    return (
      <div className="need-evidence" aria-busy="true">
        <p className="muted small">Loading the evidence…</p>
      </div>
    );
  if (read.state === "none")
    return (
      <div className="need-evidence" data-state="none">
        <p className="need-line warn">Nothing was handed to review yet, so there is no evidence to approve.</p>
      </div>
    );
  if (read.state === "error")
    return (
      <div className="need-evidence" data-state="error">
        <p className="need-line warn" role="alert">{read.why}.</p>
        <button type="button" className="btn" onClick={retry}>Retry</button>
      </div>
    );
  const p = read.packet;
  return (
    <div className="need-evidence" data-state="ready">
      <p className="ev-head">
        Evidence <code className="ev-root" title={p.evidence_root} data-root={p.evidence_root}>{shortHash(p.evidence_root)}</code>
      </p>
      {p.self_reported_only && (
        <details className="ev-warn">
          <summary><Icon name="caution" /><span>Self-reported only</span></summary>
          <p>All of this evidence comes from the task's own workers. Nobody else attached anything, and no automated check has verified it.</p>
        </details>
      )}
      {items && items.length ? (
        <ul className="ev-list">
          {items.map((e, i) => (
            <li key={`${e.kind}-${e.sha ?? i}`} className="ev-item" data-ev={e.kind}>
              <span className="ev-kind">{e.kind === "artifact" ? "File" : sentence(e.label)}</span>
              {e.kind === "artifact" && <span className="ev-name">{e.label}</span>}
              {e.about && <span className="ev-name">{e.about}</span>}
              {e.sha && <code className="ev-hash" title={e.sha}>{shortHash(e.sha)}</code>}
              {e.tier && <span className={`ev-tier tier-${e.tier.wire}`} data-tier={e.tier.wire} title={e.tier.title}>{e.tier.word}</span>}
              {e.unlinked && <span className="ev-unlinked">no longer linked to the task</span>}
            </li>
          ))}
        </ul>
      ) : (
        <p className="need-line warn">No evidence was handed over: no result and no linked artifacts.</p>
      )}
    </div>
  );
}

/** "automated check" reads "Automated check" as a label. */
function sentence(s: string): string {
  return s ? s[0].toUpperCase() + s.slice(1) : s;
}
