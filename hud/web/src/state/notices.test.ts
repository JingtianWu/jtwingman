import { afterEach, expect, it, vi } from "vitest";
import type { ServerNotification } from "../protocol/ServerNotification";
import type { Notice } from "../protocol/v2/Notice";
import type { NoticeListResponse } from "../protocol/v2/NoticeListResponse";
import { notificationShell, Notices, type NotificationShell } from "./notices";

afterEach(() => vi.unstubAllGlobals());

const notice = (id: string, fields: Partial<Notice> = {}): Notice => ({
  id,
  kind: "finished",
  title: `news ${id}`,
  body: "The build passes.",
  threadId: "thread-a",
  delegationId: "dlg_1",
  scheduleId: null,
  requestId: null,
  read: false,
  delivery: "pending",
  resolved: false,
  occurrences: 1,
  createdAt: 100,
  updatedAt: 100,
  ...fields,
});

const updated = (value: Notice): ServerNotification => ({ method: "notice/updated", params: { notice: value } });
const removed = (...ids: string[]): ServerNotification => ({ method: "notice/removed", params: { ids } });
/// A backend that is never asked to dismiss.
const dismissNothing = async () => ({ dismissed: [] });

/// The notices, a shell that records what it is asked, and which conversation the user views.
function setup(view: { panelsOpen: boolean; threadId: string | null } = { panelsOpen: false, threadId: null }) {
  const shell = { post: vi.fn(), remove: vi.fn(), permission: vi.fn(async () => "granted" as const) };
  const changed = vi.fn();
  const notices = new Notices(
    async () => ({ data: [], nextCursor: null }),
    dismissNothing,
    shell as NotificationShell,
    (threadId) => view.panelsOpen && view.threadId === threadId,
    changed,
  );
  return { notices, shell, changed, view };
}

it("posts an item that turns unheard while the panels are closed", () => {
  const { notices, shell } = setup({ panelsOpen: false, threadId: "thread-a" });
  notices.apply(updated(notice("a")));
  expect(shell.post).not.toHaveBeenCalled();

  notices.apply(updated(notice("a", { delivery: "unheard" })));

  expect(shell.post).toHaveBeenCalledExactlyOnceWith(notice("a", { delivery: "unheard" }));
});

it("posts an item that turns unheard while another conversation is open", () => {
  const { notices, shell } = setup({ panelsOpen: true, threadId: "thread-b" });

  notices.apply(updated(notice("a", { delivery: "unheard" })));

  expect(shell.post).toHaveBeenCalledOnce();
});

it("posts an item with no conversation", () => {
  const { notices, shell } = setup({ panelsOpen: true, threadId: "thread-a" });

  notices.apply(updated(notice("a", { kind: "reminder", threadId: null, delivery: "unheard" })));

  expect(shell.post).toHaveBeenCalledOnce();
});

it("never posts an item whose conversation is in view", () => {
  const { notices, shell } = setup({ panelsOpen: true, threadId: "thread-a" });

  notices.apply(updated(notice("a", { delivery: "unheard" })));

  expect(shell.post).not.toHaveBeenCalled();
});

it("never posts heard, read, resolved, silent or pending items", () => {
  const { notices, shell } = setup();

  notices.apply(updated(notice("heard", { delivery: "heard", read: true })));
  notices.apply(updated(notice("read", { delivery: "unheard", read: true })));
  notices.apply(updated(notice("resolved", { kind: "waiting", delivery: "unheard", resolved: true })));
  notices.apply(updated(notice("silent", { kind: "failed", delivery: "silent" })));
  notices.apply(updated(notice("pending")));
  notices.apply(updated(notice("speaking", { delivery: "speaking" })));

  expect(shell.post).not.toHaveBeenCalled();
});

it("posts an item once, however often it changes while unheard", () => {
  const { notices, shell } = setup();

  notices.apply(updated(notice("a", { kind: "failed", delivery: "unheard" })));
  notices.apply(updated(notice("a", { kind: "failed", delivery: "unheard", occurrences: 2, updatedAt: 200 })));

  expect(shell.post).toHaveBeenCalledOnce();
});

it("removes the notification once the item is read, heard or resolved", () => {
  const { notices, shell } = setup();
  for (const id of ["read", "heard", "resolved"]) {
    notices.apply(updated(notice(id, { kind: "waiting", delivery: "unheard" })));
  }

  notices.apply(updated(notice("read", { kind: "waiting", delivery: "unheard", read: true })));
  notices.apply(updated(notice("heard", { kind: "waiting", delivery: "heard", read: true })));
  notices.apply(updated(notice("resolved", { kind: "waiting", delivery: "unheard", resolved: true })));
  notices.apply(updated(notice("read", { kind: "waiting", delivery: "unheard", read: true, resolved: true })));

  expect(shell.remove.mock.calls).toEqual([["read"], ["heard"], ["resolved"]]);
});

it("a list read at start posts nothing, and its unheard items are not posted when they change", async () => {
  const pages: Record<string, NoticeListResponse> = {
    first: { data: [notice("a", { delivery: "unheard", updatedAt: 300 })], nextCursor: "a" },
    a: { data: [notice("b", { kind: "waiting", delivery: "unheard", updatedAt: 200 })], nextCursor: null },
  };
  const list = vi.fn(async ({ cursor }: { cursor?: string | null }) => pages[cursor ?? "first"]);
  const shell = { post: vi.fn(), remove: vi.fn(), permission: vi.fn(async () => null) };
  const changed = vi.fn();
  const notices = new Notices(list, dismissNothing, shell, () => false, changed);

  await notices.load();
  notices.apply(updated(notice("a", { delivery: "unheard", occurrences: 2, updatedAt: 400 })));

  expect(list).toHaveBeenCalledWith({ cursor: null });
  expect(list).toHaveBeenCalledWith({ cursor: "a" });
  expect(notices.all().map(({ id }) => id)).toEqual(["a", "b"]);
  expect(shell.post).not.toHaveBeenCalled();
});

it("keeps a change that arrives while the list loads", async () => {
  let answer: (page: NoticeListResponse) => void = () => {};
  const notices = new Notices(
    () => new Promise((resolve) => { answer = resolve; }),
    dismissNothing,
    null,
    () => false,
    () => {},
  );
  const loading = notices.load();
  notices.apply(updated(notice("a", { read: true, updatedAt: 200 })));
  answer({ data: [notice("a")], nextCursor: null });
  await loading;

  expect(notices.get("a")?.read).toBe(true);
});

it("a removed notice leaves the list and its notification", () => {
  const { notices, shell, changed } = setup();
  notices.apply(updated(notice("a", { delivery: "unheard", updatedAt: 200 })));
  notices.apply(updated(notice("b", { delivery: "unheard", updatedAt: 100 })));
  expect(shell.post).toHaveBeenCalledTimes(2);
  changed.mockClear();

  notices.apply(removed("a"));

  expect(notices.all().map(({ id }) => id)).toEqual(["b"]);
  expect(notices.get("a")).toBeUndefined();
  expect(shell.remove).toHaveBeenCalledExactlyOnceWith("a");
  expect(changed).toHaveBeenCalledOnce();
});

it("a notice removed while the list loads is not listed", async () => {
  let answer: (page: NoticeListResponse) => void = () => {};
  const notices = new Notices(
    () => new Promise((resolve) => { answer = resolve; }),
    dismissNothing,
    null,
    () => false,
    () => {},
  );
  const loading = notices.load();
  notices.apply(removed("a"));
  answer({ data: [notice("a"), notice("b")], nextCursor: null });
  await loading;

  expect(notices.all().map(({ id }) => id)).toEqual(["b"]);
});

it("dismissing asks the backend once while it is in flight, and never for waiting work not yet answered", async () => {
  let answer: (ids: string[]) => void = () => {};
  const dismiss = vi.fn((_params: { ids: string[] }) =>
    new Promise<{ dismissed: string[] }>((resolve) => { answer = (dismissed) => resolve({ dismissed }); }));
  const shell = { post: vi.fn(), remove: vi.fn(), permission: vi.fn(async () => null) };
  const notices = new Notices(async () => ({ data: [], nextCursor: null }), dismiss, shell, () => false, () => {});
  notices.apply(updated(notice("done", { read: true })));
  notices.apply(updated(notice("asks", { kind: "waiting", read: true })));
  notices.apply(updated(notice("answered", { kind: "waiting", resolved: true })));

  const first = notices.dismiss("done");
  void notices.dismiss("done");
  // It is off the list while it goes.
  expect(notices.all().map(({ id }) => id)).not.toContain("done");
  answer(["done"]);
  await first;

  expect(dismiss.mock.calls).toEqual([[{ ids: ["done"] }]]);
  expect(notices.all().map(({ id }) => id).sort()).toEqual(["answered", "asks"]);
  expect(shell.remove).toHaveBeenCalledWith("done");

  await notices.dismiss("asks");
  expect(dismiss).toHaveBeenCalledOnce();
  expect(notices.get("asks")).toBeDefined();

  const answered = notices.dismiss("answered");
  answer(["answered"]);
  await answered;
  expect(dismiss.mock.calls.at(-1)).toEqual([{ ids: ["answered"] }]);
  expect(notices.all().map(({ id }) => id)).toEqual(["asks"]);
});

it("waiting items stay listed after being read, until and after they are resolved", () => {
  const { notices } = setup();
  notices.apply(updated(notice("w", { kind: "waiting", delivery: "unheard", updatedAt: 100 })));
  notices.apply(updated(notice("f", { updatedAt: 150 })));

  notices.update(notice("w", { kind: "waiting", delivery: "unheard", read: true, updatedAt: 200 }));

  expect(notices.all().map(({ id, read, resolved }) => ({ id, read, resolved }))).toEqual([
    { id: "w", read: true, resolved: false },
    { id: "f", read: false, resolved: false },
  ]);
  notices.apply(updated(notice("w", { kind: "waiting", read: true, resolved: true, updatedAt: 300 })));
  expect(notices.get("w")?.resolved).toBe(true);
});

it("asks the shell whether notifications are allowed, and reports a change", async () => {
  const { notices, shell, changed } = setup();
  shell.permission.mockResolvedValueOnce("denied" as never);

  await notices.refreshPermission();
  expect(notices.permission).toBe("denied");
  expect(changed).toHaveBeenCalledOnce();

  shell.permission.mockResolvedValueOnce("denied" as never);
  await notices.refreshPermission();
  expect(changed).toHaveBeenCalledOnce();
});

it("speaks the shell's notification messages", async () => {
  const messages: unknown[] = [];
  vi.stubGlobal("webkit", { messageHandlers: { notification: { postMessage: async (message: { type: string }) => {
    messages.push(message);
    return message.type === "status" ? { ok: true, permission: "notDetermined" } : { ok: true, posted: true };
  } } } });
  const shell = notificationShell()!;

  shell.post(notice("a", { kind: "reminder", threadId: null }));
  shell.remove("a");
  const permission = await shell.permission();

  expect(messages).toEqual([
    { type: "post", id: "a", title: "news a", body: "The build passes.", conversationId: null },
    { type: "remove", id: "a" },
    { type: "status" },
  ]);
  expect(permission).toBe("notDetermined");
});

it("has no shell outside JT.app, and no permission when JT.app cannot post", async () => {
  vi.stubGlobal("webkit", { messageHandlers: {} });
  expect(notificationShell()).toBeNull();

  vi.stubGlobal("webkit", { messageHandlers: { notification: {
    postMessage: async () => ({ ok: false, error: "Notifications need JT.app" }),
  } } });
  expect(await notificationShell()!.permission()).toBeNull();
});

it("a list read at start removes the notifications of items dealt with while the page reloaded", async () => {
  const shell = { post: vi.fn(), remove: vi.fn(), permission: vi.fn(async () => null) };
  const notices = new Notices(
    async () => ({
      data: [
        notice("read", { delivery: "unheard", read: true }),
        notice("heard", { delivery: "heard", read: true }),
        notice("answered", { kind: "waiting", delivery: "unheard", resolved: true }),
        notice("waiting", { delivery: "unheard" }),
      ],
      nextCursor: null,
    }),
    dismissNothing,
    shell,
    () => false,
    () => {},
  );

  await notices.load();

  expect(shell.remove.mock.calls.map(([id]) => id).sort()).toEqual(["answered", "heard", "read"]);
  expect(shell.post).not.toHaveBeenCalled();
});

it("holds a removal so Undo deletes nothing, then sends it, at most 100 at a time", async () => {
  vi.useFakeTimers();
  try {
    const dismiss = vi.fn(async ({ ids }: { ids: string[] }) => ({ dismissed: ids }));
    const notices = new Notices(async () => ({ data: [], nextCursor: null }), dismiss, null, () => false, () => {});
    const ids = Array.from({ length: 150 }, (_, index) => `n${index}`);
    for (const id of ids) notices.apply(updated(notice(id, { read: true })));
    notices.apply(updated(notice("asks", { kind: "waiting" })));
    const listed = () => notices.all().map(({ id }) => id);

    notices.removeSoon([...ids, "asks"]);
    expect(listed()).toEqual(["asks"]);
    expect(notices.holding()).toBe(true);
    notices.keepHeld();
    await vi.runAllTimersAsync();
    expect(listed()).toHaveLength(151);
    expect(dismiss).not.toHaveBeenCalled();

    notices.removeSoon([...ids, "asks"]);
    await vi.runAllTimersAsync();
    expect(notices.holding()).toBe(false);
    expect(dismiss.mock.calls.map(([params]) => params.ids.length)).toEqual([100, 50]);
    expect(dismiss.mock.calls.flatMap(([params]) => params.ids)).toEqual(ids);
    expect(listed()).toEqual(["asks"]);
  } finally {
    vi.useRealTimers();
  }
});

it("a second removal sends the first, and news on a held item brings it back", async () => {
  const dismiss = vi.fn(async ({ ids }: { ids: string[] }) => ({ dismissed: ids }));
  const notices = new Notices(async () => ({ data: [], nextCursor: null }), dismiss, null, () => false, () => {});
  for (const id of ["a", "b", "c"]) notices.apply(updated(notice(id, { read: true })));
  notices.removeSoon(["a"]);
  notices.removeSoon(["b", "c"]);
  expect(dismiss.mock.calls).toEqual([[{ ids: ["a"] }]]);
  // It failed once more: the user has not seen that.
  notices.apply(updated(notice("b", { occurrences: 2, updatedAt: 200 })));
  notices.removeHeld();
  await vi.waitFor(() => expect(notices.all().map(({ id }) => id)).toEqual(["b"]));
  expect(dismiss.mock.calls.at(-1)).toEqual([{ ids: ["c"] }]);
});

it("a refused removal lists its items again and says so", async () => {
  const failed = vi.fn();
  const notices = new Notices(async () => ({ data: [], nextCursor: null }),
    async () => { throw new Error("disk full"); }, null, () => false, () => {}, failed);
  notices.apply(updated(notice("a", { read: true })));
  notices.removeSoon(["a"]);
  notices.removeHeld();
  await vi.waitFor(() => expect(failed).toHaveBeenCalledOnce());
  expect(notices.all().map(({ id }) => id)).toEqual(["a"]);
});
