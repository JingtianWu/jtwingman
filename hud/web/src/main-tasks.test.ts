import { afterEach, expect, it, vi } from "vitest";
import type { JtLeftPanel } from "./components/jt-left-panel";
import type { JtRightPanel } from "./components/jt-right-panel";

afterEach(() => { document.body.replaceChildren(); vi.unstubAllGlobals(); });

const work = (status: string, fields: Record<string, unknown> = {}) => ({
  id: "dlg_1", executor: "codex", threadId: "t1", instruction: "Fix the failing build", status,
  lastMessage: null, lastError: null, waitingFor: [], createdAt: 1, updatedAt: 1, ...fields,
});

it("lists running work in Ongoing tasks, a waiting task turns to the user there and in the mailbox, and its conversation's row rings until the work ends", async () => {
  vi.stubGlobal("requestAnimationFrame", () => 0);
  vi.stubGlobal("cancelAnimationFrame", () => {});
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  vi.stubGlobal("webkit", { messageHandlers: {
    hudReady: { postMessage() {} }, presentation: { postMessage() {} }, voice: { postMessage() {} },
    backend: { postMessage(line: string) {
      const { id, method, params } = JSON.parse(line);
      if (id === undefined || method === undefined) return;
      const result =
        method === "environment/info" ? { shell: { name: "zsh", path: "/bin/zsh" }, cwd: "file:///Users/someone" }
        : method === "thread/list" && params.sectionId === null
          ? { data: [{ id: "t1", name: "Build", preview: "", createdAt: 1, updatedAt: 1 }], nextCursor: null }
        : method === "thread/list" || method === "thread/timeline/list" ? { data: [], nextCursor: null }
        : method === "delegation/list" ? { data: [work("running", { lastMessage: "Reading the logs" })], nextCursor: null }
        : method === "thread/start" ? { thread: { id: "t2" }, cwd: "/Users/someone", approvalPolicy: "on-request",
          sandbox: { type: "readOnly", networkAccess: false } }
        : method === "config/read" ? { config: { approval_policy: null, approvals_reviewer: null, sandbox_mode: null } }
        : {};
      queueMicrotask(() => window.hud.receive(JSON.stringify({ id, result })));
    } },
  } });
  await import("./main");
  const right = document.querySelector("jt-right-panel") as JtRightPanel;
  const left = document.querySelector("jt-left-panel") as JtLeftPanel;
  const text = (selector: string) => right.querySelector(selector)?.textContent?.trim();

  await vi.waitFor(() => expect(text(".task__work")).toBe("Codex: Fix the failing build"));
  expect(text(".task__state")).toBe("Working");
  expect(text(".task__said")).toBe("Reading the logs");
  await vi.waitFor(() => expect(left.querySelector(".session-glyph__work--running")).not.toBeNull());

  const updated = (delegation: unknown) =>
    window.hud.receive(JSON.stringify({ method: "delegation/updated", params: { delegation } }));
  // A waiting task says so in Ongoing; its mailbox item carries its request, and its conversation's
  // row says it waits too.
  updated(work("waiting", { waitingFor: [
    { id: "req_1", title: "Run cargo test", options: [{ id: "1", name: "Allow", kind: "allowOnce" }] },
  ] }));
  window.hud.receive(JSON.stringify({ method: "notice/updated", params: { notice: {
    id: "ntc_1", kind: "waiting", title: "Run cargo test?", body: "", threadId: "t1", delegationId: "dlg_1",
    scheduleId: null, read: false, delivery: "unheard", resolved: false, occurrences: 1, createdAt: 2, updatedAt: 2,
  } } }));
  await vi.waitFor(() => expect(text(".task__state")).toBe("Needs you"));
  await vi.waitFor(() => expect(left.querySelector(".context-mailbox__count")?.textContent).toBe("1"));
  left.querySelector<HTMLButtonElement>(".context-mailbox")!.click();
  await vi.waitFor(() => expect(left.querySelector(".notice--waiting .notice__title")?.textContent).toBe("Run cargo test?"));
  await vi.waitFor(() => expect(left.querySelector(".session-glyph__work--waiting")).not.toBeNull());

  updated(work("running", { lastMessage: "Running the tests" }));
  await vi.waitFor(() => expect(text(".task__state")).toBe("Working"));
  expect(text(".task__said")).toBe("Running the tests");

  updated(work("idle"));
  // The panel stays, and says that nothing runs.
  await vi.waitFor(() => expect(text(".tasks .tasks__empty")).toBe("No ongoing tasks"));
  expect(right.querySelector(".task-list")).toBeNull();
  await vi.waitFor(() => expect(left.querySelector(".session-glyph__work")).toBeNull());
});
