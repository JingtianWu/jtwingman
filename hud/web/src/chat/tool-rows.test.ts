import { afterEach, beforeEach, expect, it, vi } from "vitest";
import "../components/jt-chat";
import type { JtChat } from "../components/jt-chat";
import type { Delegation } from "../protocol/v2/Delegation";
import type { ThreadItem } from "../protocol/v2/ThreadItem";
import type { ThreadTimelineEntry } from "../protocol/v2/ThreadTimelineEntry";
import type { ThreadVoiceItem } from "../protocol/v2/ThreadVoiceItem";
import { Conversation } from "../state/conversation";

beforeEach(() => {
  vi.stubGlobal("requestAnimationFrame", () => 0);
  vi.stubGlobal("cancelAnimationFrame", () => {});
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  vi.stubGlobal("IntersectionObserver", class { observe() {} unobserve() {} disconnect() {} });
});

afterEach(() => {
  document.body.replaceChildren();
  vi.unstubAllGlobals();
});

type ToolCallItem = Extract<ThreadItem, { type: "toolCall" }>;

function call(id: string, tool: string, args: unknown, fields: Partial<ToolCallItem> = {}): ToolCallItem {
  return {
    type: "toolCall",
    id,
    namespace: null,
    tool,
    arguments: args as ToolCallItem["arguments"],
    status: "inProgress",
    result: null,
    success: null,
    error: null,
    durationMs: null,
    ...fields,
  };
}

function said(id: string, role: "user" | "assistant", text: string, at: number): ThreadVoiceItem {
  return { id, voiceSessionId: "s", createdAtMs: BigInt(at), type: "transcriptSegment", role, text };
}

function placed(id: string, itemId: string, at: number): ThreadVoiceItem {
  return { id, voiceSessionId: "s", createdAtMs: BigInt(at), type: "bemItemPromoted", turnId: "turn", itemId, presentation: { type: "wholeItem" } };
}

/// The live stream: each record as voice sends it, each item as its call starts and ends.
function live(conversation: Conversation, records: ThreadVoiceItem[], items: ThreadItem[]) {
  for (const record of records) {
    conversation.apply({ method: "thread/voice/item/completed", params: { threadId: "t", item: record } });
  }
  for (const item of items) {
    conversation.apply({ method: "item/completed", params: { threadId: "t", turnId: "turn", item, completedAtMs: 0 } });
  }
}

async function mount(conversation: Conversation, fields: Partial<JtChat> = {}): Promise<JtChat> {
  const chat = document.createElement("jt-chat") as JtChat;
  chat.rows = conversation.rows();
  Object.assign(chat, fields);
  document.body.append(chat);
  await chat.updateComplete;
  return chat;
}

const rowOf = (chat: JtChat, id: string) => chat.querySelector<HTMLElement>(`[data-tool-call="${id}"]`)!;
const text = (element: Element | null | undefined) => element?.textContent?.replace(/\s+/g, " ").trim() ?? "";

it("shows each call between the lines around it, collapsed, with its state, and opens to its input and result", async () => {
  const conversation = new Conversation(() => {});
  conversation.apply({ method: "thread/voice/item/completed", params: { threadId: "t", item: said("u", "user", "Open Notes", 1000) } });
  conversation.apply({ method: "thread/voice/item/completed", params: { threadId: "t", item: placed("p", "open-1", 2000) } });
  conversation.apply({ method: "thread/voice/item/completed", params: { threadId: "t", item: said("a", "assistant", "It did not open.", 3000) } });
  conversation.apply({ method: "item/started", params: { threadId: "t", turnId: "turn", item: call("open-1", "open_app", { bundle_id: "com.apple.Notes" }), startedAtMs: 0 } });
  const chat = await mount(conversation);

  const keys = [...chat.querySelectorAll("[data-chat-row-key]")].map((row) => row.getAttribute("data-chat-row-key"));
  expect(keys).toEqual(["u", "p", "a"]);
  expect(rowOf(chat, "open-1").dataset.outcome).toBe("running");
  expect(text(rowOf(chat, "open-1").querySelector(".chat-tool-row"))).toBe("Open app com.apple.Notes Running");
  expect(rowOf(chat, "open-1").querySelector(".chat-tool-msg-body")).toBeNull();

  conversation.apply({
    method: "item/completed",
    params: { threadId: "t", turnId: "turn", completedAtMs: 0, item: call("open-1", "open_app", { bundle_id: "com.apple.Notes" }, { status: "failed", success: false, error: "No app has that bundle id" }) },
  });
  chat.rows = conversation.rows();
  await chat.updateComplete;
  expect(rowOf(chat, "open-1").dataset.outcome).toBe("failed");
  expect(text(rowOf(chat, "open-1").querySelector(".chat-tool-failure"))).toBe("failed");

  rowOf(chat, "open-1").querySelector<HTMLButtonElement>(".chat-tool-row")!.click();
  await chat.updateComplete;
  const body = rowOf(chat, "open-1").querySelector(".chat-tool-msg-body");
  expect(text(body?.querySelector(".chat-tool-kv"))).toBe("bundle_id: com.apple.Notes");
  expect(text(body?.querySelector(".chat-tool-card__block"))).toBe("Tool error No app has that bundle id");
  expect(text(body?.querySelector(".chat-tool-card__outcome"))).toBe("Failed");
});

it("shows a call waiting for the user's answer as waiting", async () => {
  const conversation = new Conversation(() => {});
  live(conversation, [placed("p", "wait-1", 1000)], []);
  conversation.apply({ method: "item/started", params: { threadId: "t", turnId: "turn", item: call("wait-1", "wait_for_user", {}), startedAtMs: 0 } });
  const chat = await mount(conversation, { waitingItems: new Set(["wait-1"]) });
  expect(rowOf(chat, "wait-1").dataset.outcome).toBe("waiting");
  expect(text(rowOf(chat, "wait-1").querySelector(".chat-tool-waiting"))).toBe("Waiting for you");
});

it("folds a run of calls into one summary counted from the rows' own outcomes", async () => {
  const conversation = new Conversation(() => {});
  live(
    conversation,
    [said("u", "user", "Look", 1000), placed("p1", "read-1", 2000), placed("p2", "search-1", 3000), placed("p3", "open-1", 4000)],
    [
      call("read-1", "read_file", { file_path: "/Users/me/notes.txt" }, { status: "completed", success: true, result: "hello" }),
      call("search-1", "web_search", { query: "weather" }, { status: "failed", success: false, error: "offline" }),
      call("open-1", "open_app", { bundle_id: "com.apple.Notes" }, { status: "completed", success: true, result: "{}" }),
    ],
  );
  const chat = await mount(conversation);
  const groups = chat.querySelectorAll(".chat-activity-group");
  expect(groups).toHaveLength(1);
  const summary = groups[0].querySelector(".chat-activity-group__summary")!;
  expect(text(summary)).toBe("1 read · 1 search · 1 other operation 1 failed");
  // Closed, the rows are not shown; open, each row says what the summary counted.
  expect(chat.querySelectorAll("[data-tool-call]")).toHaveLength(0);
  (summary as HTMLButtonElement).click();
  await chat.updateComplete;
  const outcomes = [...chat.querySelectorAll<HTMLElement>("[data-tool-call]")].map((row) => row.dataset.outcome);
  expect(outcomes).toEqual(["succeeded", "failed", "succeeded"]);
  expect(text(rowOf(chat, "read-1").querySelector(".chat-tool-row"))).toBe("Read notes.txt ~ Completed");
});

it("never hides a call that waits for the user inside a run", async () => {
  const conversation = new Conversation(() => {});
  live(conversation, [placed("p1", "read-1", 1000), placed("p2", "wait-1", 2000)], [
    call("read-1", "read_file", { file_path: "/tmp/a" }, { status: "completed", success: true, result: "a" }),
  ]);
  conversation.apply({ method: "item/started", params: { threadId: "t", turnId: "turn", item: call("wait-1", "wait_for_user", {}), startedAtMs: 0 } });
  const chat = await mount(conversation, { waitingItems: new Set(["wait-1"]) });
  const summary = chat.querySelector<HTMLButtonElement>(".chat-activity-group__summary")!;
  expect(summary.getAttribute("aria-expanded")).toBe("true");
  expect(summary.disabled).toBe(true);
  expect(rowOf(chat, "wait-1").dataset.outcome).toBe("waiting");
  expect(text(summary)).toContain("1 waiting for you");
});

it("keeps what the reader opened across new rows and updates", async () => {
  const conversation = new Conversation(() => {});
  live(conversation, [placed("p1", "read-1", 1000)], [
    call("read-1", "read_file", { file_path: "/tmp/a" }, { status: "completed", success: true, result: "a" }),
  ]);
  const chat = await mount(conversation);
  rowOf(chat, "read-1").querySelector<HTMLButtonElement>(".chat-tool-row")!.click();
  await chat.updateComplete;
  live(conversation, [said("a", "assistant", "Read it.", 2000)], []);
  chat.rows = conversation.rows();
  await chat.updateComplete;
  expect(rowOf(chat, "read-1").querySelector(".chat-tool-msg-body")).not.toBeNull();
  // A second call joins the first's run; the run opens closed, and the row inside stays open.
  live(conversation, [placed("p0", "read-0", 500)], [
    call("read-0", "read_file", { file_path: "/tmp/b" }, { status: "completed", success: true, result: "b" }),
  ]);
  chat.rows = conversation.rows();
  await chat.updateComplete;
  chat.querySelector<HTMLButtonElement>(".chat-activity-group__summary")!.click();
  await chat.updateComplete;
  expect(rowOf(chat, "read-1").querySelector(".chat-tool-msg-body")).not.toBeNull();
  expect(rowOf(chat, "read-0").querySelector(".chat-tool-msg-body")).toBeNull();
});

it("a task card shows the call, not the work's live state", async () => {
  const conversation = new Conversation(() => {});
  const args = { instruction: "Tidy the desktop", executor: "computer_use" };
  live(conversation, [placed("p1", "hand-1", 1000), placed("p2", "read-1", 2000)], [
    call("hand-1", "delegate", args, { status: "completed", success: true, result: JSON.stringify({ delegation_id: "d1", executor: "computer_use", status: "starting" }) }),
    call("read-1", "read_file", { file_path: "/tmp/a" }, { status: "completed", success: true, result: "a" }),
  ]);
  const chat = await mount(conversation);
  const card = () => chat.querySelector<HTMLElement>(".chat-task-card")!;
  const shown = () => [text(card().querySelector(".task__work")), text(card().querySelector(".task__state")), card().querySelector(".task__said"), card().querySelector("button")];
  expect(shown()).toEqual(["Tidy the desktop", "computer_use · Running in background", null, null]);
  // The card stands alone; the next call is its own row.
  expect(chat.querySelector(".chat-activity-group")).toBeNull();

  // The work runs, waits for the user and ends: the card still shows the call as it came out,
  // with no request, or latest words.
  const work: Delegation = {
    id: "d1", executor: "computer_use", threadId: "t", instruction: "Tidy the desktop", status: "running",
    lastMessage: "Moving the screenshots", lastError: null, waitingFor: [], holder: "agent",
    waitingDraft: null,
    resumeObservationRequired: false, goal: null, createdAt: 1, updatedAt: 2,
  };
  for (const delegation of [
    work,
    { ...work, status: "waiting" as const, waitingFor: [
      { id: "req_1", title: "Allow deleting 3 files", options: [{ id: "1", name: "Allow", kind: "allowOnce" as const }] },
    ] },
    { ...work, status: "idle" as const, lastMessage: "All tidy." },
  ]) {
    chat.delegations = new Map([["d1", delegation]]);
    await chat.updateComplete;
    expect(shown()).toEqual(["Tidy the desktop", "computer_use · Running in background", null, null]);
  }
  expect(card().getAttribute("role")).toBe("button");

  // A call that could not start says so, with its error.
  live(conversation, [placed("p3", "hand-2", 3000)], [
    call("hand-2", "delegate", { instruction: "Fix the build" }, { status: "failed", success: false, error: "No such executor" }),
  ]);
  chat.rows = conversation.rows();
  await chat.updateComplete;
  const failed = rowOf(chat, "hand-2");
  expect([text(failed.querySelector(".task__state")), text(failed.querySelector(".task__said"))])
    .toEqual(["Codex · Could not start", "No such executor"]);
});

it("a reloaded task card looks the same as live", async () => {
  const records = [said("u", "user", "Fix the failing test", 1000), placed("p1", "hand-1", 2000)];
  const items = [
    call("hand-1", "delegate", { instruction: "Fix the failing test", executor: "codex" }, { status: "completed", success: true, result: JSON.stringify({ delegation_id: "d1", executor: "codex", status: "starting" }) }),
  ];
  const work: Delegation = {
    id: "d1", executor: "codex", threadId: "t", instruction: "Fix the failing test", status: "running",
    lastMessage: "Reading the test", lastError: null, waitingFor: [], holder: "agent",
    waitingDraft: null,
    resumeObservationRequired: false, goal: null, createdAt: 1, updatedAt: 2,
  };
  const streamed = new Conversation(() => {});
  live(streamed, records, items);
  const reloaded = new Conversation(() => {});
  reloaded.prependHistory([
    ...records.map((item, position) => ({ type: "realtime" as const, position, item })),
    ...items.map((item, index) => ({ type: "item" as const, position: 10 + index, turnId: "turn", item })),
  ], null);
  // Live, the work has just started; reloaded, it ended long ago.
  const liveChat = await mount(streamed, { delegations: new Map([["d1", work]]) });
  const historyChat = await mount(reloaded, {
    delegations: new Map([["d1", { ...work, status: "failed", lastMessage: null, lastError: "The tests still fail" }]]),
  });
  const shown = (chat: JtChat) => chat.querySelector(".chat-thread-inner")!.innerHTML.replace(/<!--[^]*?-->/g, "");
  expect(historyChat.querySelector(".chat-task-card")).not.toBeNull();
  expect(shown(historyChat)).toBe(shown(liveChat));
});

it("shows reloaded history as the live stream showed it", async () => {
  const records = [said("u", "user", "Look", 1000), placed("p1", "read-1", 2000), placed("p2", "search-1", 3000), said("a", "assistant", "Done.", 4000)];
  const items = [
    call("read-1", "read_file", { file_path: "/tmp/a" }, { status: "completed", success: true, result: "a" }),
    call("search-1", "web_search", { query: "q" }, { status: "failed", success: false, error: "offline" }),
  ];
  const streamed = new Conversation(() => {});
  live(streamed, records, items);
  const reloaded = new Conversation(() => {});
  const entries: ThreadTimelineEntry[] = [
    ...records.map((item, position) => ({ type: "realtime" as const, position, item })),
    ...items.map((item, index) => ({ type: "item" as const, position: 10 + index, turnId: "turn", item })),
  ];
  reloaded.prependHistory(entries, null);
  const liveChat = await mount(streamed);
  const historyChat = await mount(reloaded);
  const shown = (chat: JtChat) => chat.querySelector(".chat-thread-inner")!.innerHTML.replace(/<!--[^]*?-->/g, "");
  expect(shown(historyChat)).toBe(shown(liveChat));
});

it("shows tool input and output as text, never as markup", async () => {
  const conversation = new Conversation(() => {});
  live(conversation, [placed("p1", "read-1", 1000)], [
    call("read-1", "read_file", { file_path: "/tmp/page.html" }, { status: "completed", success: true, result: "<img src=x onerror=alert(1)><b>bold</b>" }),
  ]);
  const chat = await mount(conversation);
  rowOf(chat, "read-1").querySelector<HTMLButtonElement>(".chat-tool-row")!.click();
  await chat.updateComplete;
  const body = rowOf(chat, "read-1").querySelector(".chat-tool-msg-body")!;
  expect(body.querySelector("img, b")).toBeNull();
  expect(text(body.querySelector(".chat-tool-card__block-content"))).toBe("<img src=x onerror=alert(1)><b>bold</b>");
});

it("shows completed web searches without structured results as completed, live and after reload", async () => {
  const item: ThreadItem = { type: "webSearch", id: "search", query: "weather", action: { type: "search", query: "weather", queries: null }, results: null };
  const record = placed("p", item.id, 1000);
  const streamed = new Conversation(() => {});
  live(streamed, [record], [item]);
  const history = new Conversation(() => {});
  history.prependHistory([
    { type: "realtime", position: 0, item: record },
    { type: "item", position: 1, turnId: "turn", item },
  ], null);
  for (const conversation of [streamed, history]) {
    const chat = await mount(conversation);
    expect(rowOf(chat, item.id).dataset.outcome).toBe("succeeded");
  }
});

it("shows unfinished history as unknown and only a live call as running", async () => {
  const item = call("open", "open_app", { bundle_id: "com.apple.Notes" });
  const conversation = new Conversation(() => {});
  conversation.prependHistory([
    { type: "realtime", position: 0, item: placed("p", item.id, 1000) },
    { type: "item", position: 1, turnId: "turn", item },
  ], null);
  const chat = await mount(conversation);
  expect(rowOf(chat, item.id).dataset.outcome).toBe("unknown");
  expect(text(rowOf(chat, item.id))).toContain("Outcome unknown");
  conversation.apply({ method: "item/started", params: { threadId: "t", turnId: "turn", item, startedAtMs: 0 } });
  chat.rows = conversation.rows();
  await chat.updateComplete;
  expect(rowOf(chat, item.id).dataset.outcome).toBe("running");
  expect(text(rowOf(chat, item.id))).toContain("Running");
  conversation.apply({ method: "turn/completed", params: { threadId: "t", turn: {
    id: "turn", items: [], itemsView: "notLoaded", status: "interrupted", error: null,
    startedAt: null, completedAt: null, durationMs: null,
  } } });
  chat.rows = conversation.rows();
  await chat.updateComplete;
  expect(rowOf(chat, item.id).dataset.outcome).toBe("unknown");
  live(conversation, [], [{ ...item, status: "completed", success: true, result: "Opened" }]);
  chat.rows = conversation.rows();
  await chat.updateComplete;
  expect(rowOf(chat, item.id).dataset.outcome).toBe("succeeded");
  expect(text(rowOf(chat, item.id))).toContain("Completed");
});

it("keeps an open group open when older calls join it and when new calls arrive", async () => {
  const conversation = new Conversation(() => {});
  const done = (id: string) => call(id, "read_file", { file_path: `/tmp/${id}` }, { status: "completed", success: true, result: id });
  live(conversation, [placed("p1", "one", 1000), placed("p2", "two", 2000)], [done("one"), done("two")]);
  const chat = await mount(conversation);
  chat.querySelector<HTMLButtonElement>(".chat-activity-group__summary")!.click();
  await chat.updateComplete;
  conversation.prependHistory([
    { type: "realtime", position: 0, item: placed("p0", "older", 500) },
    { type: "item", position: 1, turnId: "turn", item: done("older") },
  ], null);
  chat.rows = conversation.rows();
  await chat.updateComplete;
  expect(chat.querySelector(".chat-activity-group__summary")!.getAttribute("aria-expanded")).toBe("true");
  live(conversation, [placed("p3", "newer", 3000)], [done("newer")]);
  chat.rows = conversation.rows();
  await chat.updateComplete;
  expect(chat.querySelectorAll("[data-tool-call]")).toHaveLength(4);
  chat.querySelector<HTMLButtonElement>(".chat-activity-group__summary")!.click();
  await chat.updateComplete;
  expect(chat.querySelectorAll("[data-tool-call]")).toHaveLength(0);
});
