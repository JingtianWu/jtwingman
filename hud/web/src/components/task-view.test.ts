import { render } from "lit";
import { afterEach, describe, expect, it, vi } from "vitest";
import { renderTaskCard } from "../chat/chat-tool-cards.ts";
import type { ServerNotification } from "../protocol/ServerNotification";
import type { Delegation } from "../protocol/v2/Delegation";
import type { DelegationAction } from "../protocol/v2/DelegationAction";
import type { DelegationControlParams } from "../protocol/v2/DelegationControlParams";
import type { DelegationReadParams } from "../protocol/v2/DelegationReadParams";
import type { DelegationReadResponse } from "../protocol/v2/DelegationReadResponse";
import type { DelegationRequest } from "../protocol/v2/DelegationRequest";
import type { DelegationRespondParams } from "../protocol/v2/DelegationRespondParams";
import { TaskDetail } from "../state/delegations.ts";
import { CONTROL_TASK, OPEN_TASK, renderOngoingTasks, type TaskControlRequest } from "./ongoing-tasks.ts";
import { renderTaskView, showTaskView, taskControls, type TaskControls } from "./task-view.ts";

afterEach(() => {
  document.body.replaceChildren();
  Reflect.deleteProperty(HTMLDialogElement.prototype, "showModal");
  Reflect.deleteProperty(HTMLDialogElement.prototype, "close");
  Reflect.deleteProperty(Element.prototype, "getAnimations");
});

const work = (status: Delegation["status"], fields: Partial<Delegation> = {}): Delegation => ({
  id: "dlg_1",
  executor: "codex",
  threadId: "t1",
  instruction: "Fix the failing build",
  status,
  lastMessage: null,
  lastError: null,
  waitingFor: [],
  waitingDraft: null,
  holder: "agent",
  resumeObservationRequired: false,
  goal: null,
  createdAt: 1,
  updatedAt: 1,
  ...fields,
});

const action = (id: string, outcome: DelegationAction["outcome"], title: string | null = `Run ${id}`): DelegationAction => ({
  id, title, kind: "execute", startedAt: 1, endedAt: outcome === "succeeded" || outcome === "failed" ? 2 : null, outcome,
});

const request = (
  id: string,
  title: string,
  options: DelegationRequest["options"] = [{ id: "1", name: "Allow", kind: "allowOnce" }],
): DelegationRequest => ({ id, title, options });

const response = (delegation: Delegation, fields: Partial<DelegationReadResponse> = {}): DelegationReadResponse => ({
  delegation, plan: [], actions: [], nextCursor: null, ...fields,
});

/// The view drawn into the page for a task read by `read`.
async function view(read: (params: DelegationReadParams) => Promise<DelegationReadResponse>) {
  const host = document.createElement("div");
  document.body.append(host);
  const detail = new TaskDetail("dlg_1", undefined, read, () => render(renderTaskView(detail), host));
  await detail.refresh();
  const texts = (selector: string) => [...host.querySelectorAll(selector)].map((element) => element.textContent?.replace(/\s+/g, " ").trim());
  return { host, detail, texts };
}

it("shows the plan with each step's state", async () => {
  const { texts } = await view(async () => response(work("running"), { plan: [
    { text: "Read the failing test", state: "done" },
    { text: "Fix the parser", state: "running" },
    { text: "Run the tests", state: "pending" },
  ] }));

  expect(texts(".task-view__step")).toEqual([
    "Read the failing test Done",
    "2. Fix the parser Under way",
    "3. Run the tests Pending",
  ]);
  expect(texts(".task-view__meta")).toEqual(["Codex · Working"]);
});

it("shows progress and follows updates", async () => {
  let reply = response(work("running", { lastMessage: "Reading the logs" }), {
    plan: [{ text: "Read", state: "done" }, { text: "Fix", state: "running" }],
    actions: [action("call_1", "running", "Read build.log")],
  });
  const reads: DelegationReadParams[] = [];
  const { detail, texts } = await view(async (params) => {
    reads.push(params);
    return reply;
  });
  expect(texts(".task-view__steps-done")).toEqual(["1 of 2 steps done"]);
  expect(texts(".task-view__said")).toEqual(["Reading the logs"]);
  expect(texts(".task-view__action")).toEqual(["Read build.log Under way"]);

  reply = response(work("waiting", { lastMessage: "May I run the tests?", waitingFor: [request("req_1", "Run cargo test")] }), {
    plan: [{ text: "Read", state: "done" }, { text: "Fix", state: "done" }],
    actions: [action("call_1", "succeeded", "Read build.log"), action("call_2", "running", "Run cargo test")],
  });
  const updated: ServerNotification = { method: "delegation/updated", params: { delegation: reply.delegation } };
  detail.apply(updated);
  detail.apply({ method: "delegation/updated", params: { delegation: work("idle", { id: "dlg_other" }) } });

  await vi.waitFor(() => expect(texts(".task-view__action")).toEqual([
    "Read build.log Succeeded",
    "Run cargo test Under way",
  ]));
  expect(texts(".task-view__steps-done")).toEqual(["2 of 2 steps done"]);
  expect(texts(".task-view__waiting")).toEqual(["Waiting for you: Run cargo test"]);
  expect(texts(".task-view__meta")).toEqual(["Codex · Waiting for you"]);
  expect(reads).toEqual([{ id: "dlg_1", cursor: null }, { id: "dlg_1", cursor: null }]);
});

describe("shows a goal's status, tokens and budget", () => {
  const goal = (fields: Partial<NonNullable<Delegation["goal"]>> = {}): NonNullable<Delegation["goal"]> => ({
    objective: "Fix the failing build",
    status: "active",
    tokenBudget: null,
    tokensUsed: 0,
    remainingTokens: null,
    turnsUsed: null,
    maxTurns: null,
    reason: null,
    timeUsedSeconds: 0,
    createdAt: 1,
    updatedAt: 1,
    ...fields,
  });

  it("with its budget, as Codex's goal summary", async () => {
    const { texts } = await view(async () => response(work("idle", { goal: goal({
      status: "budgetLimited", tokenBudget: 50_000, tokensUsed: 63_876, remainingTokens: 0, timeUsedSeconds: 90 * 60,
    }) })));
    expect(texts(".task-view__goal .task-view__heading")).toEqual(["Goal"]);
    expect(texts(".task-view__goal-line")).toEqual([
      "Status: Out of budget",
      "Time used: 1h 30m",
      "Tokens used: 63.9K",
      "Token budget: 50K",
    ]);
  });

  it("without a budget, and with the objective once a steer changed it", async () => {
    const { texts } = await view(async () => response(work("running", { goal: goal({
      objective: "Fix the failing build, then the flaky test", tokensUsed: 5_250, timeUsedSeconds: 59,
    }) })));
    expect(texts(".task-view__goal-line")).toEqual([
      "Status: Active",
      "Objective: Fix the failing build, then the flaky test",
      "Time used: 59s",
      "Tokens used: 5.25K",
    ]);
  });

  it.each([
    ["paused", "Paused"],
    ["blocked", "Blocked"],
    ["usageLimited", "Out of usage"],
    ["complete", "Met"],
  ] as [NonNullable<Delegation["goal"]>["status"], string][])("%s", async (status, label) => {
    const { texts } = await view(async () => response(work("idle", { goal: goal({ status, tokensUsed: 950 }) })));
    expect(texts(".task-view__goal-line")).toEqual([`Status: ${label}`, "Time used: 0s", "Tokens used: 950"]);
  });

  it("JT drives: tokens unknown, its turns of twenty, and why JT paused or blocked it", async () => {
    const driven = { tokensUsed: null, turnsUsed: 4, maxTurns: 20, timeUsedSeconds: 300 };
    const blocked = await view(async () => response(work("idle", { goal: goal({
      ...driven, status: "blocked", reason: "turn budget exhausted (20/20)", turnsUsed: 20,
    }) })));
    expect(blocked.texts(".task-view__goal-line")).toEqual([
      "Status: Blocked",
      "Reason: turn budget exhausted (20/20)",
      "Time used: 5m",
      "Turns used: 20 of 20",
    ]);
    document.body.replaceChildren();
    const active = await view(async () => response(work("running", { goal: goal(driven) })));
    expect(active.texts(".task-view__goal-line")).toEqual(["Status: Active", "Time used: 5m", "Turns used: 4 of 20"]);
  });

  it("not for work that is not a goal", async () => {
    const { host } = await view(async () => response(work("running")));
    expect(host.querySelector(".task-view__goal")).toBeNull();
  });
});

it("shows a waiting draft in full with its target and expiry", async () => {
  // A long body with line breaks and spacing, as a real message has: none of it is cut or folded.
  const body = `Hi Sam,\n\n${"The venue moved to the north hall;  doors open at six.\n".repeat(60)}Thanks`;
  const expiresAt = 1_700_001_800;
  const { host, texts } = await view(async () => response(work("waiting", {
    waitingFor: [request("req_1", "Send this message to Sam")],
    waitingDraft: {
      requestId: "req_1",
      hash: "ab",
      kind: "message",
      target: "sam@example.com",
      fields: [{ name: "subject", value: "Venue change" }, { name: "body", value: body }],
      expiresAt,
    },
  })));

  expect(texts(".task-view__waiting")).toEqual(["Waiting for you: Send this message to Sam"]);
  const draft = host.querySelector(".task-view__draft");
  // Under the question it waits on, labelled as the agent's draft.
  expect(host.querySelector(".task-view__waiting")?.nextElementSibling).toBe(draft?.closest("jt-draft-review"));
  // This view only reads the task, so it offers no answer.
  expect(host.querySelectorAll("button")).toHaveLength(0);
  expect(draft?.getAttribute("aria-label")).toBe("The agent's draft");
  expect(texts(".task-view__draft-target")).toEqual(["Draft message for sam@example.com"]);
  expect(texts(".task-view__draft-name")).toEqual(["subject", "body"]);
  expect([...host.querySelectorAll(".task-view__draft-value")].map((value) => value.textContent)).toEqual(["Venue change", body]);
  // expiresAt is in seconds; the user reads it in their own time.
  const at = new Date(expiresAt * 1000);
  expect(texts(".task-view__draft-expiry")).toEqual([
    `Review expires at ${at.toLocaleTimeString([], { hour: "numeric", minute: "2-digit" })}`,
  ]);
  expect(host.querySelector(".task-view__draft-expiry time")?.getAttribute("datetime")).toBe(at.toISOString());
});

it("shows no draft for a question without one, nor once the task stops waiting", async () => {
  const draft = { requestId: "req_1", hash: "ab", kind: "post", target: "example.com", fields: [{ name: "text", value: "Hello" }], expiresAt: 1 };
  const plain = await view(async () => response(work("waiting", { waitingFor: [request("req_1", "Run cargo test")], waitingDraft: null })));
  expect(plain.host.querySelector(".task-view__draft")).toBeNull();
  document.body.replaceChildren();
  const answered = await view(async () => response(work("running", { waitingDraft: draft })));
  expect(answered.host.querySelector(".task-view__draft")).toBeNull();
});

it("reads on from the first page with an action under way, keeping settled pages", async () => {
  const pages: Record<string, DelegationReadResponse> = {
    start: response(work("running"), { actions: [action("a", "succeeded"), action("b", "failed")], nextCursor: "2" }),
    "2": response(work("running"), { actions: [action("c", "running")], nextCursor: "3" }),
    "3": response(work("running"), { actions: [action("d", "succeeded")] }),
  };
  const reads: (string | null | undefined)[] = [];
  const { detail } = await view(async ({ cursor }) => {
    reads.push(cursor);
    return pages[cursor ?? "start"];
  });
  expect(detail.actions().map(({ id }) => id)).toEqual(["a", "b", "c", "d"]);

  pages["2"] = response(work("running"), { actions: [action("c", "unknown")], nextCursor: "3" });
  pages["3"] = response(work("running"), { actions: [action("d", "succeeded"), action("e", "running")] });
  await detail.refresh();
  await detail.refresh();

  expect(reads).toEqual([null, "2", "3", "2", "3", "3"]);
  expect(detail.actions().map(({ id, outcome }) => `${id}:${outcome}`)).toEqual([
    "a:succeeded", "b:failed", "c:unknown", "d:succeeded", "e:running",
  ]);
});

describe("a finished task shows its result", () => {
  it("as the executor's final words", async () => {
    const { texts } = await view(async () => response(work("idle", { lastMessage: "The build passes again." })));
    expect(texts(".task-view__result")).toEqual(["The build passes again."]);
    expect(texts(".task-view__said")).toEqual([]);
    expect(texts(".task-view__meta")).toEqual(["Codex · Done"]);
  });

  it("as a worker's result with its receipt", async () => {
    const said = "The form needs your card number. Receipt: needs input; filled 3 of 4 fields";
    const { texts } = await view(async () => response(work("idle", { executor: "browser_use", lastMessage: said })));
    expect(texts(".task-view__result")).toEqual([said]);
  });

  it("as what failed", async () => {
    const { texts } = await view(async () => response(work("failed", { lastMessage: "Trying again", lastError: "the executor exited" })));
    expect(texts(".task-view__result")).toEqual(["the executor exited"]);
  });

  it("not before it has ended", async () => {
    const { texts } = await view(async () => response(work("running", { lastMessage: "Halfway" })));
    expect(texts(".task-view__result")).toEqual([]);
  });
});

it("lists actions with succeeded, failed and unknown", async () => {
  const { host, texts } = await view(async () => response(work("interrupted"), { actions: [
    action("call_1", "succeeded", "Read src/parser.rs"),
    action("call_2", "failed", "Run cargo test"),
    action("call_3", "unknown", "Edit src/parser.rs"),
    action("call_4", "unknown", null),
  ] }));

  expect(texts(".task-view__action")).toEqual([
    "Read src/parser.rs Succeeded",
    "Run cargo test Failed",
    "Edit src/parser.rs Unknown",
    "execute Unknown",
  ]);
  expect([...host.querySelectorAll(".task-view__action")].map((row) => row.className.trim())).toEqual([
    "task-view__action task-view__action--succeeded",
    "task-view__action task-view__action--failed",
    "task-view__action task-view__action--unknown",
    "task-view__action task-view__action--unknown",
  ]);
  expect(texts(".task-view__meta")).toEqual(["Codex · Interrupted"]);
});

it("says when the task could not be read", async () => {
  const { texts } = await view(async () => { throw new Error("no delegation dlg_1"); });
  expect(texts(".task-view__error")).toEqual(["no delegation dlg_1"]);
});

it("a task's row in Ongoing tasks asks for its view", () => {
  const host = document.createElement("div");
  document.body.append(host);
  render(renderOngoingTasks([work("running")]), host);
  const opened: string[] = [];
  document.body.addEventListener(OPEN_TASK, (event) => opened.push((event as CustomEvent<string>).detail));

  host.querySelector<HTMLElement>(".task")!.click();
  host.querySelector<HTMLElement>(".task")!.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));

  expect(opened).toEqual(["dlg_1", "dlg_1"]);
});

it("a chat task card asks for its view once its work is known", () => {
  const host = document.createElement("div");
  document.body.append(host);
  const card = {
    id: "call_1", name: "delegate", args: { instruction: "Fix the failing build", executor: "codex" },
    outputText: JSON.stringify({ delegation_id: "dlg_1" }), images: [], live: false, completed: true,
  };
  const options = { isWaiting: () => false, isExpanded: () => false, onToggle: () => {} };
  const opened: string[] = [];
  document.body.addEventListener(OPEN_TASK, (event) => opened.push((event as CustomEvent<string>).detail));

  render(renderTaskCard(card, undefined, options), host);
  host.querySelector<HTMLElement>(".chat-task-card")!.click();
  render(renderTaskCard(card, work("idle"), options), host);
  host.querySelector<HTMLElement>(".chat-task-card")!.click();

  expect(opened).toEqual(["dlg_1"]);
});

it("an open view hears its task until it closes", async () => {
  HTMLDialogElement.prototype.showModal = function () {
    this.open = true;
  };
  HTMLDialogElement.prototype.close = function () {
    this.open = false;
  };
  Element.prototype.getAnimations = () => [];
  const listeners = new Set<(notification: ServerNotification) => void>();
  let delegation = work("running", { lastMessage: "Reading" });
  const closed = showTaskView({
    id: "dlg_1",
    known: delegation,
    read: async () => response(delegation),
    listen: (receive) => {
      listeners.add(receive);
      return () => listeners.delete(receive);
    },
  });
  const said = () => document.querySelector(".task-view__said")?.textContent;
  await vi.waitFor(() => expect(said()).toBe("Reading"));

  delegation = work("running", { lastMessage: "Fixing" });
  for (const listener of listeners) listener({ method: "delegation/updated", params: { delegation } });
  await vi.waitFor(() => expect(said()).toBe("Fixing"));

  document.querySelector("dialog")!.dispatchEvent(new Event("cancel", { cancelable: true }));
  await closed;
  expect(listeners.size).toBe(0);
});

describe("offers only the controls the state allows", () => {
  const offered = async (delegation: Delegation, actions: DelegationAction[] = []) => {
    const host = document.createElement("div");
    document.body.append(host);
    const controls: TaskControls = { busy: false, error: null, give: () => {} };
    const detail = new TaskDetail("dlg_1", undefined, async () => response(delegation, { actions }), () =>
      render(renderTaskView(detail, controls), host));
    await detail.refresh();
    return [...host.querySelectorAll(".task-view__control")].map((button) => button.textContent?.trim());
  };

  it.each([
    ["starting", ["Pause task", "Stop task"]],
    ["running", ["Pause task", "Stop task"]],
    ["waiting", ["Pause task", "Stop task"]],
    ["paused", ["Resume task", "Stop task"]],
    ["interrupted", ["Resume task", "Retry task", "Stop task"]],
    ["failed", ["Retry task"]],
    ["idle", []],
    ["stopped", []],
  ] as [Delegation["status"], string[]][])("%s work", async (status, labels) => {
    expect(await offered(work(status))).toEqual(labels);
  });

  it("offers to resume a goal JT ended blocked, not one its executor runs", async () => {
    const blocked = (turnsUsed: number | null): Delegation["goal"] => ({
      objective: "Find a table at Rosa's", status: "blocked", tokenBudget: null, tokensUsed: turnsUsed === null ? 900 : null,
      remainingTokens: null, turnsUsed, maxTurns: turnsUsed === null ? null : 20, reason: null,
      timeUsedSeconds: 0, createdAt: 1, updatedAt: 1,
    });
    expect(await offered(work("idle", { goal: blocked(20) }))).toEqual(["Resume task"]);
    expect(await offered(work("idle", { goal: blocked(null) }))).toEqual([]);
  });

  it("asks to review before retrying when an action's outcome is unknown", async () => {
    const actions = [action("call_1", "succeeded"), action("call_2", "unknown", "Click Send")];
    expect(await offered(work("interrupted"), actions)).toEqual(["Resume task", "Retry after review", "Stop task"]);
    expect(await offered(work("failed"), actions)).toEqual(["Retry after review"]);
  });

  it("offers JT's own agents' interrupted work only a new run: its session ended with JT", async () => {
    expect(await offered(work("interrupted", { executor: "computer_use" }))).toEqual(["Retry task", "Stop task"]);
    expect(await offered(work("interrupted", { executor: "browser_use" }), [action("call_1", "unknown")])).toEqual([
      "Retry after review",
      "Stop task",
    ]);
  });

  it("gives none from a view that cannot control the task", async () => {
    const { host } = await view(async () => response(work("running")));
    expect(host.querySelectorAll(".task-view__control")).toHaveLength(0);
  });
});

it("sends the chosen control with the state the user saw, and shows a refusal", async () => {
  HTMLDialogElement.prototype.showModal = function () {
    this.open = true;
  };
  HTMLDialogElement.prototype.close = function () {
    this.open = false;
  };
  Element.prototype.getAnimations = () => [];
  let delegation = work("running");
  const sent: DelegationControlParams[] = [];
  let refuse: string | null = null;
  const closed = showTaskView({
    id: "dlg_1",
    known: delegation,
    read: async () => response(delegation),
    listen: () => () => {},
    control: async (params) => {
      sent.push(params);
      if (refuse) throw new Error(refuse);
      delegation = work("paused");
      return { delegation };
    },
  });
  const labels = () => [...document.querySelectorAll(".task-view__control")].map((button) => button.textContent?.trim());
  const button = (label: string) =>
    [...document.querySelectorAll<HTMLButtonElement>(".task-view__control")].find((element) => element.textContent?.trim() === label)!;
  await vi.waitFor(() => expect(labels()).toEqual(["Pause task", "Stop task"]));

  button("Pause task").click();
  await vi.waitFor(() => expect(labels()).toEqual(["Resume task", "Stop task"]));
  expect(document.querySelector(".task-view__meta")?.textContent).toBe("Codex · Paused");

  refuse = "Task changed; refresh and try again";
  button("Stop task").click();
  await vi.waitFor(() =>
    expect(document.querySelector(".task-view__controls .task-view__error")?.textContent).toBe(refuse));
  expect(sent).toEqual([
    { id: "dlg_1", action: "pause", expectedStatus: "running" },
    { id: "dlg_1", action: "stop", expectedStatus: "paused" },
  ]);

  document.querySelector("dialog")!.dispatchEvent(new Event("cancel", { cancelable: true }));
  await closed;
});

it("the task view answers a waiting request", async () => {
  HTMLDialogElement.prototype.showModal = function () {
    this.open = true;
  };
  HTMLDialogElement.prototype.close = function () {
    this.open = false;
  };
  Element.prototype.getAnimations = () => [];
  const listeners = new Set<(notification: ServerNotification) => void>();
  let delegation = work("waiting", { waitingFor: [request("req_1", "Run cargo test", [
    { id: "1", name: "Allow once", kind: "allowOnce" },
    { id: "2", name: "Always allow", kind: "allowAlways" },
    { id: "3", name: "Reject", kind: "rejectOnce" },
  ])] });
  const sent: DelegationRespondParams[] = [];
  let finish = () => {};
  let refuse: string | null = null;
  const closed = showTaskView({
    id: "dlg_1",
    known: delegation,
    read: async () => response(delegation),
    listen: (receive) => {
      listeners.add(receive);
      return () => listeners.delete(receive);
    },
    control: async () => ({ delegation }),
    respond: (params) => {
      sent.push(params);
      if (refuse) return Promise.reject(new Error(refuse));
      return new Promise((resolve) => {
        finish = () => {
          delegation = work("running");
          resolve({ delegation });
        };
      });
    },
  });
  const answers = () => [...document.querySelectorAll<HTMLButtonElement>(".task-view__request .approval__action")];
  const labels = () => answers().map((button) => button.textContent?.trim());

  // One button per option the request offers, under what it asks.
  await vi.waitFor(() => expect(labels()).toEqual(["Allow once", "Always allow", "Reject"]));
  expect(document.querySelector(".task-view__waiting")?.textContent).toBe("Waiting for you: Run cargo test");

  // The chosen option goes by its handle, and every button waits while it is sent.
  answers()[1].click();
  expect(sent).toEqual([{ id: "dlg_1", requestId: "req_1", optionId: "2" }]);
  expect(answers().every((button) => button.disabled)).toBe(true);
  answers()[2].click();
  expect(sent).toHaveLength(1);
  finish();
  await vi.waitFor(() => expect(answers()).toHaveLength(0));

  // A refusal, such as an answer given elsewhere first, is shown and the buttons come back.
  delegation = work("waiting", { waitingFor: [request("req_2", "Delete build/")] });
  for (const listener of listeners) listener({ method: "delegation/updated", params: { delegation } });
  await vi.waitFor(() => expect(labels()).toEqual(["Allow"]));
  refuse = "request `req_2` of delegation dlg_1 was already answered with another choice";
  answers()[0].click();
  await vi.waitFor(() =>
    expect(document.querySelector(".task-view__controls .task-view__error")?.textContent).toBe(refuse));
  expect(sent.at(-1)).toEqual({ id: "dlg_1", requestId: "req_2", optionId: "1" });
  expect(answers()[0].disabled).toBe(false);

  document.querySelector("dialog")!.dispatchEvent(new Event("cancel", { cancelable: true }));
  await closed;
});

it("the task view answers a draft under its whole text, with the hash of the draft shown", async () => {
  HTMLDialogElement.prototype.showModal = function () {
    this.open = true;
  };
  HTMLDialogElement.prototype.close = function () {
    this.open = false;
  };
  Element.prototype.getAnimations = () => [];
  const delegation = work("waiting", {
    waitingFor: [request("req_1", "Send this message to Ana?", [
      { id: "1", name: "Approve once", kind: "allowOnce" },
      { id: "2", name: "Reject", kind: "rejectOnce" },
    ])],
    waitingDraft: {
      requestId: "req_1",
      hash: "ab",
      kind: "message",
      target: "Ana in Messages",
      fields: [{ name: "body", value: "See you at 6." }],
      expiresAt: 1_700_001_800,
    },
  });
  const sent: DelegationRespondParams[] = [];
  const closed = showTaskView({
    id: "dlg_1",
    known: delegation,
    read: async () => response(delegation),
    listen: () => () => {},
    control: async () => ({ delegation }),
    respond: async (params) => {
      sent.push(params);
      return { delegation };
    },
  });

  const buttons = () => [...document.querySelectorAll<HTMLButtonElement>(".task-view__request .approval__action")];
  await vi.waitFor(() => expect(buttons().map((button) => button.textContent)).toEqual(["Approve", "Reject"]));
  expect(document.querySelector(".task-view__draft")!.compareDocumentPosition(buttons()[0])
    & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
  await vi.waitFor(() => expect(buttons()[0].disabled).toBe(false), 3000);
  buttons()[0].click();
  expect(sent).toEqual([{ id: "dlg_1", requestId: "req_1", optionId: "1", draftHash: "ab" }]);

  document.querySelector("dialog")!.dispatchEvent(new Event("cancel", { cancelable: true }));
  await closed;
});

it("sends the displayed status while a newer paginated read is unfinished", async () => {
  HTMLDialogElement.prototype.showModal = function () {
    this.open = true;
  };
  HTMLDialogElement.prototype.close = function () {
    this.open = false;
  };
  Element.prototype.getAnimations = () => [];
  let finishPage!: (page: DelegationReadResponse) => void;
  const lastPage = new Promise<DelegationReadResponse>((resolve) => { finishPage = resolve; });
  const read = vi.fn(async ({ cursor }: DelegationReadParams) => cursor
    ? lastPage
    : response(work("paused"), { nextCursor: "2" }));
  const sent: DelegationControlParams[] = [];
  const closed = showTaskView({
    id: "dlg_1",
    known: work("running"),
    read,
    listen: () => () => {},
    control: async (params) => {
      sent.push(params);
      throw new Error("Task changed; refresh and try again");
    },
  });

  try {
    await vi.waitFor(() => expect(read).toHaveBeenCalledWith({ id: "dlg_1", cursor: "2" }));
    expect(document.querySelector(".task-view__meta")?.textContent).toBe("Codex · Working");
    const stop = [...document.querySelectorAll<HTMLButtonElement>(".task-view__control")]
      .find((button) => button.textContent?.trim() === "Stop task")!;
    stop.click();
    expect(sent).toEqual([{ id: "dlg_1", action: "stop", expectedStatus: "running" }]);
    await vi.waitFor(() =>
      expect(document.querySelector(".task-view__controls .task-view__error")?.textContent)
        .toBe("Task changed; refresh and try again"));
  } finally {
    finishPage(response(work("paused")));
    document.querySelector("dialog")!.dispatchEvent(new Event("cancel", { cancelable: true }));
    await closed;
  }
});

describe("taking control and handing it back", () => {
  const labels = (delegation: Delegation) => taskControls(delegation, []).map((control) => control.label);
  const agent = (executor: string, status: Delegation["status"], fields: Partial<Delegation> = {}) =>
    work(status, { executor, ...fields });

  it("offers Take control on a background agent's task in progress, and Hand back while the user holds it", () => {
    expect([
      labels(agent("browser_use", "running")),
      labels(agent("computer_use", "paused")),
      labels(agent("computer_use", "paused", { holder: "user" })),
      labels(agent("computer_use", "waiting", { holder: "user" })),
      labels(agent("computer_use", "interrupted")),
      labels(agent("codex", "running")),
      labels(agent("computer_use", "idle")),
    ]).toEqual([
      ["Pause task", "Take control", "Stop task"],
      ["Resume task", "Take control", "Stop task"],
      ["Hand back", "Stop task"],
      ["Hand back", "Stop task"],
      ["Retry task", "Stop task"],
      ["Pause task", "Stop task"],
      [],
    ]);
  });

  it("the task view takes control and hands it back", async () => {
    HTMLDialogElement.prototype.showModal = function () {
      this.open = true;
    };
    HTMLDialogElement.prototype.close = function () {
      this.open = false;
    };
    Element.prototype.getAnimations = () => [];
    let delegation = agent("computer_use", "running");
    const sent: DelegationControlParams[] = [];
    const closed = showTaskView({
      id: "dlg_1",
      known: delegation,
      read: async () => response(delegation),
      listen: () => () => {},
      control: async (params) => {
        sent.push(params);
        delegation = params.action === "take"
          ? agent("computer_use", "paused", { holder: "user" })
          : agent("computer_use", "running", { resumeObservationRequired: true });
        return { delegation };
      },
    });
    const press = (label: string) =>
      [...document.querySelectorAll<HTMLButtonElement>(".task-view__control")]
        .find((button) => button.textContent?.trim() === label)!.click();
    const meta = () => document.querySelector(".task-view__meta")?.textContent;
    press("Take control");
    await vi.waitFor(() => expect(meta()).toBe("Computer · You have control"));
    press("Hand back");
    await vi.waitFor(() => expect(meta()).toBe("Computer · Looking again first"));
    expect(sent).toEqual([
      { id: "dlg_1", action: "take", expectedStatus: "running" },
      { id: "dlg_1", action: "release", expectedStatus: "paused" },
    ]);
    document.querySelector("dialog")!.dispatchEvent(new Event("cancel", { cancelable: true }));
    await closed;
  });

  it("a row in Ongoing tasks hands back or stops its task with the status shown, without opening it", () => {
    const host = document.createElement("div");
    document.body.append(host);
    render(renderOngoingTasks([
      agent("computer_use", "paused", { holder: "user" }),
      agent("browser_use", "running", { id: "dlg_2" }),
      agent("codex", "waiting", { id: "dlg_3" }),
    ]), host);
    const controls: TaskControlRequest[] = [];
    const opened: string[] = [];
    host.addEventListener(CONTROL_TASK, (event) => controls.push((event as CustomEvent<TaskControlRequest>).detail));
    host.addEventListener(OPEN_TASK, (event) => opened.push((event as CustomEvent<string>).detail));

    expect([...host.querySelectorAll(".task__state")].map((state) => state.textContent?.trim()))
      .toEqual(["You have control", "Working", "Needs you"]);
    for (const button of host.querySelectorAll("button")) button.click();
    expect([controls, opened]).toEqual([[
      { id: "dlg_1", action: "release", expectedStatus: "paused" },
      { id: "dlg_2", action: "stop", expectedStatus: "running" },
    ], []]);
  });
});
