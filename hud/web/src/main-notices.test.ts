import { afterEach, expect, it, vi } from "vitest";
import type { JtLeftPanel } from "./components/jt-left-panel";

afterEach(() => { document.body.replaceChildren(); vi.unstubAllGlobals(); });

const notice = (id: string, fields: Record<string, unknown> = {}) => ({
  id, kind: "finished", title: `news ${id}`, body: "", threadId: "t1", delegationId: "dlg_1", scheduleId: null,
  read: false, delivery: "unheard", resolved: false, occurrences: 1, createdAt: 1, updatedAt: 1, ...fields,
});

it("startup_lists_waiting_items_without_posting_notifications", async () => {
  const requests: { method: string; params: Record<string, unknown> }[] = [];
  const shellMessages: { type: string; id?: string }[] = [];
  vi.stubGlobal("requestAnimationFrame", () => 0);
  vi.stubGlobal("cancelAnimationFrame", () => {});
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  vi.stubGlobal("webkit", { messageHandlers: {
    hudReady: { postMessage() {} }, presentation: { postMessage() {} }, voice: { postMessage() {} },
    notification: { postMessage: async (message: { type: string; id?: string }) => {
      shellMessages.push(message);
      return message.type === "status" ? { ok: true, permission: "denied" } : { ok: true };
    } },
    backend: { postMessage(line: string) {
      const { id, method, params } = JSON.parse(line);
      if (id === undefined || method === undefined) return;
      requests.push({ method, params });
      const result =
        method === "environment/info" ? { shell: { name: "zsh", path: "/bin/zsh" }, cwd: "file:///Users/someone" }
        : method === "thread/list" || method === "thread/timeline/list" || method === "delegation/list"
          ? { data: [], nextCursor: null }
        : method === "notice/list" ? { data: [
            notice("ntc_w", { kind: "waiting", title: "Allow the install?", updatedAt: 20 }),
            notice("ntc_f", { title: "Fix the build", read: true, delivery: "heard", updatedAt: 10 }),
          ], nextCursor: null }
        : method === "notice/read" ? { notice: notice("ntc_w", { kind: "waiting", title: "Allow the install?",
            read: true, updatedAt: 30 }) }
        : method === "thread/start" ? { thread: { id: "t2" }, cwd: "/Users/someone", approvalPolicy: "on-request",
          sandbox: { type: "readOnly", networkAccess: false } }
        : method === "config/read" ? { config: { approval_policy: null, approvals_reviewer: null, sandbox_mode: null } }
        : {};
      queueMicrotask(() => window.hud.receive(JSON.stringify({ id, result })));
    } },
  } });
  await import("./main");
  const left = document.querySelector("jt-left-panel") as JtLeftPanel;
  const rows = () => [...left.querySelectorAll(".notice")].map((row) => ({
    title: row.querySelector(".notice__title")?.textContent?.trim(),
    isNew: row.classList.contains("notice--new"),
    meta: row.querySelector(".notice__icon")?.getAttribute("aria-label"),
  }));

  // The tile says how many are new, and opens the mailbox.
  await vi.waitFor(() => expect(left.querySelector(".context-mailbox__count")?.textContent).toBe("1"));
  expect(left.querySelector("jt-mailbox")).toBeNull();
  window.hudPresentation.receive({ panelsOpen: true });
  left.querySelector<HTMLButtonElement>(".context-mailbox")!.click();

  // Items that waited while JT.app was closed are listed, newest first, and nothing is posted.
  await vi.waitFor(() => expect(rows()).toEqual([
    { title: "Allow the install?", isNew: true, meta: "Needs you" },
    { title: "Fix the build", isNew: false, meta: "Finished" },
  ]));
  await vi.waitFor(() => expect(left.querySelector(".inbox-off")?.textContent).toContain("Notifications are off"));
  expect(shellMessages.filter(({ type }) => type === "post")).toEqual([]);

  // News that turns unheard elsewhere, or while the panels are closed is posted.
  window.hud.receive(JSON.stringify({ method: "notice/updated", params: { notice: notice("ntc_x", { threadId: "t9" }) } }));
  await vi.waitFor(() => expect(shellMessages.filter(({ type }) => type === "post").map(({ id }) => id)).toEqual(["ntc_x"]));

  // Opening a waiting item reads it; it stays listed and still waits.
  left.querySelector<HTMLButtonElement>(".notice--waiting .notice__open")!.click();
  await vi.waitFor(() => expect(requests.some(({ method, params }) => method === "notice/read" && params.id === "ntc_w"))
    .toBe(true));
  await vi.waitFor(() => expect(rows().find(({ title }) => title === "Allow the install?"))
    .toEqual({ title: "Allow the install?", isNew: false, meta: "Needs you" }));
  expect(shellMessages).toContainEqual({ type: "remove", id: "ntc_w" });

  // Answered work stays in the mailbox without the waiting highlight.
  window.hud.receive(JSON.stringify({ method: "notice/updated", params: { notice: notice("ntc_w", {
    kind: "waiting", title: "Allow the install?", read: true, resolved: true, updatedAt: 40,
  }) } }));
  await vi.waitFor(() => expect(rows().find(({ title }) => title === "Allow the install?"))
    .toEqual({ title: "Allow the install?", isNew: false, meta: "Answered" }));
  expect(left.querySelector(".notice--waiting")).toBeNull();

  // A click on JT.app's notification of an item with no conversation opens the mailbox on it.
  window.hudPresentation.receive({ panelsOpen: false });
  await vi.waitFor(() => expect(left.querySelector("jt-mailbox")).toBeNull());
  window.hud.receive(JSON.stringify({ method: "notice/updated", params: { notice: notice("ntc_r", {
    kind: "reminder", title: "Call the dentist", threadId: null, delegationId: null, updatedAt: 50,
  }) } }));
  window.hudPresentation.receive({ panelsOpen: true });
  window.hudNotices.open("ntc_r", null);
  await vi.waitFor(() => expect(left.querySelector(".notice--open .notice__title")?.textContent).toBe("Call the dentist"));
  expect(requests.at(-1)).toEqual({ method: "notice/read", params: { id: "ntc_r" } });

  // And one JT.app no longer knows opens the mailbox itself.
  document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" }));
  await vi.waitFor(() => expect(left.querySelector("jt-mailbox")).toBeNull());
  window.hudNotices.openInbox();
  await vi.waitFor(() => expect(left.querySelector("jt-mailbox")).not.toBeNull());

  // A reminder put off asks for the time in seconds, leaves as the backend says so, and is announced
  // again when it comes back.
  await vi.waitFor(() => expect(left.querySelector(".notice__snooze")).not.toBeNull());
  left.querySelector<HTMLButtonElement>(".notice__snooze")!.click();
  await vi.waitFor(() => expect(left.querySelector("jt-menu [role=menuitem]")).not.toBeNull());
  left.querySelector<HTMLButtonElement>("jt-menu [role=menuitem]")!.click();
  await vi.waitFor(() => expect(left.querySelector(".mailbox__said")?.textContent).toContain("Snoozed until"));
  const snooze = requests.find(({ method }) => method === "notice/snooze")!;
  expect(snooze.params.id).toBe("ntc_r");
  expect(Math.abs(Number(snooze.params.until) - (Date.now() / 1000 + 3600))).toBeLessThan(5);
  window.hud.receive(JSON.stringify({ method: "notice/removed", params: { ids: ["ntc_r"] } }));
  await vi.waitFor(() => expect(left.querySelector(".notice__snooze")).toBeNull());
  window.hud.receive(JSON.stringify({ method: "notice/updated", params: { notice: notice("ntc_r", {
    kind: "reminder", title: "Call the dentist", threadId: null, delegationId: null, updatedAt: 60,
  }) } }));
  expect(shellMessages.at(-1)).toMatchObject({ type: "post", id: "ntc_r" });
});
