import { render } from "lit";
import { expect, it, vi } from "vitest";
import { renderTaskCard } from "../chat/chat-tool-cards";
import { renderOngoingTasks } from "../components/ongoing-tasks";
import type { ServerNotification } from "../protocol/ServerNotification";
import type { Notice } from "../protocol/v2/Notice";
import type { Delegation } from "../protocol/v2/Delegation";
import type { DelegationListResponse } from "../protocol/v2/DelegationListResponse";
import { Delegations } from "./delegations";

const work = (id: string, status: Delegation["status"], fields: Partial<Delegation> = {}): Delegation => ({
  id,
  executor: "codex",
  threadId: "thread-a",
  instruction: `work ${id}`,
  status,
  lastMessage: null,
  lastError: null,
  waitingFor: [],
  waitingDraft: null,
  holder: "agent",
  resumeObservationRequired: false,
  goal: null,
  createdAt: 100,
  updatedAt: 100,
  ...fields,
});

const updated = (delegation: Delegation): ServerNotification => ({
  method: "delegation/updated",
  params: { delegation },
});

it("loads the open work page by page and shows the newest first", async () => {
  const pages: Record<string, DelegationListResponse> = {
    first: { data: [work("1", "running", { createdAt: 200 })], nextCursor: "1" },
    "1": { data: [work("2", "starting", { createdAt: 300 })], nextCursor: null },
  };
  const list = vi.fn(async ({ cursor }: { cursor?: string | null }) => pages[cursor ?? "first"]);
  const changed = vi.fn();
  const delegations = new Delegations(list, changed);
  await delegations.load();
  expect(list).toHaveBeenCalledWith({ cursor: null, open: true });
  expect(list).toHaveBeenCalledWith({ cursor: "1", open: true });
  expect(delegations.ongoing().map((delegation) => delegation.id)).toEqual(["2", "1"]);
  expect(changed).toHaveBeenCalledTimes(1);
});

it("follows each change and drops work once it is no longer running", () => {
  const changed = vi.fn();
  const delegations = new Delegations(async () => ({ data: [], nextCursor: null }), changed);
  delegations.apply(updated(work("1", "starting")));
  delegations.apply(updated(work("1", "running", { lastMessage: "Reading the code" })));
  expect(delegations.ongoing()[0].lastMessage).toBe("Reading the code");
  delegations.apply(updated(work("1", "idle")));
  expect(delegations.ongoing()).toEqual([]);
  // Finished work never seen open still updates its chat card.
  delegations.apply(updated(work("2", "failed")));
  expect(changed).toHaveBeenCalledTimes(4);
});

it("keeps a change that arrives while the list loads", async () => {
  let answer: (response: DelegationListResponse) => void = () => {};
  const delegations = new Delegations(
    () => new Promise((resolve) => { answer = resolve; }),
    () => {},
  );
  const loading = delegations.load();
  delegations.apply(updated(work("1", "waiting")));
  delegations.apply(updated(work("2", "idle")));
  answer({ data: [work("1", "running"), work("2", "running"), work("3", "running")], nextCursor: null });
  await loading;
  // Work 1 is kept as the change said: waiting, so its conversation waits.
  expect(delegations.ongoing().map((delegation) => [delegation.id, delegation.status])).toEqual([
    ["1", "waiting"],
    ["3", "running"],
  ]);
  expect([...delegations.byThread()]).toEqual([["thread-a", "waiting"]]);
});

it("Ongoing holds every open task, what needs the user first", () => {
  const delegations = new Delegations(async () => ({ data: [], nextCursor: null }), () => {});
  const statuses: Delegation["status"][] = [
    "starting", "running", "waiting", "paused", "interrupted", "idle", "stopped", "failed",
  ];
  statuses.forEach((status, index) =>
    delegations.apply(updated(work(status, status, { createdAt: 100 - index, threadId: `thread-${status}` }))),
  );
  expect(delegations.ongoing().map((delegation) => delegation.status)).toEqual([
    "waiting", "interrupted", "starting", "running", "paused",
  ]);
  // The conversations' rows still show work JT is doing, waiting included.
  expect([...delegations.byThread()]).toEqual([
    ["thread-starting", "running"],
    ["thread-running", "running"],
    ["thread-waiting", "waiting"],
  ]);
});

it("ended work stays until its news is read or heard, and only the latest few", () => {
  const delegations = new Delegations(async () => ({ data: [], nextCursor: null }), () => {});
  const news = (delegationId: string, fields: Partial<Notice> = {}): Notice => ({
    id: `n-${delegationId}`, kind: "finished", title: "", body: "", threadId: null, delegationId, scheduleId: null,
    requestId: null, read: false, delivery: "unheard", resolved: false, occurrences: 1, createdAt: 1, updatedAt: 1, ...fields,
  });
  const shown = (notices: Notice[]) => delegations.settled(notices).map(({ id }) => id);
  delegations.apply(updated(work("done", "idle", { updatedAt: 10 })));
  delegations.apply(updated(work("failed", "failed", { updatedAt: 20 })));
  delegations.apply(updated(work("stopped", "stopped", { updatedAt: 30 })));
  expect(shown([news("done"), news("failed"), news("stopped")])).toEqual(["failed", "done"]);
  expect(shown([news("done", { read: true }), news("failed", { delivery: "heard" })])).toEqual([]);
  expect(shown([])).toEqual([]);

  for (const id of ["a", "b", "c"]) delegations.apply(updated(work(id, "idle", { updatedAt: 40 })));
  expect(shown(["a", "b", "c", "done"].map((id) => news(id)))).toEqual(["a", "b", "c"]);
});

it("marks a conversation waiting when any of its work waits", () => {
  const delegations = new Delegations(async () => ({ data: [], nextCursor: null }), () => {});
  delegations.apply(updated(work("1", "running")));
  delegations.apply(updated(work("2", "waiting")));
  delegations.apply(updated(work("3", "running", { threadId: "thread-b" })));
  delegations.apply(updated(work("4", "running", { threadId: null })));
  expect([...delegations.byThread()]).toEqual([
    ["thread-a", "waiting"],
    ["thread-b", "running"],
  ]);
});

it("knows every delegation by id for the chat's task cards, keeping changes newer than the list", async () => {
  let answer: (response: DelegationListResponse) => void = () => {};
  const list = vi.fn(() => new Promise<DelegationListResponse>((resolve) => { answer = resolve; }));
  const delegations = new Delegations(list, () => {});
  const loading = delegations.loadKnown();
  delegations.apply(updated(work("1", "idle", { lastMessage: "Done." })));
  answer({ data: [work("1", "running"), work("2", "failed")], nextCursor: null });
  await loading;
  expect(list).toHaveBeenCalledWith({ cursor: null });
  expect([...delegations.byId()].map(([id, delegation]) => [id, delegation.status])).toEqual([
    ["1", "idle"],
    ["2", "failed"],
  ]);
  expect(delegations.ongoing()).toEqual([]);
});

it("publishes changes to task cards even when the delegation was already closed", async () => {
  let shown = new Map<string, Delegation>();
  const delegations = new Delegations(
    async () => ({ data: [work("1", "idle")], nextCursor: null }),
    () => { shown = new Map(delegations.byId()); },
  );
  await delegations.loadKnown();
  delegations.apply(updated(work("1", "stopped")));
  expect(shown.get("1")?.status).toBe("stopped");
  delegations.apply(updated(work("2", "failed")));
  expect(shown.get("2")?.status).toBe("failed");
  expect(delegations.ongoing()).toEqual([]);
});

it("interrupted and paused work stays in Ongoing, and neither says Done", async () => {
  const delegations = new Delegations(
    async () => ({
      data: [work("1", "interrupted", { createdAt: 300, lastMessage: "Ran the tests" }), work("2", "paused", { createdAt: 200 })],
      nextCursor: null,
    }),
    () => {},
  );
  await delegations.load();
  delegations.apply(updated(work("3", "running", { createdAt: 100 })));
  // JT stopped while it ran; the backend says so when it comes back.
  delegations.apply(updated(work("3", "interrupted", { createdAt: 100 })));
  expect(delegations.ongoing().map((delegation) => [delegation.id, delegation.status])).toEqual([
    ["1", "interrupted"], ["3", "interrupted"], ["2", "paused"],
  ]);
  // Interrupted or paused work is not running: its conversation shows no work dot.
  expect([...delegations.byThread()]).toEqual([]);

  const panel = document.createElement("div");
  render(renderOngoingTasks(delegations.ongoing()), panel);
  const states = [...panel.querySelectorAll(".task__state")].map((state) => state.textContent?.trim());
  expect(states).toEqual(["Interrupted", "Interrupted", "Paused"]);

  const card = document.createElement("div");
  render(
    renderTaskCard(
      { id: "call-1", name: "delegate", args: { instruction: "work 1" }, images: [], live: false, completed: true },
      work("1", "interrupted", { lastMessage: "Ran the tests" }),
      { isWaiting: () => false, isExpanded: () => false, onToggle: () => {} },
    ),
    card,
  );
  expect(`${panel.textContent} ${card.textContent}`).not.toContain("Done");
});
