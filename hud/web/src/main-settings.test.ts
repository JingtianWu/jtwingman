import { afterEach, expect, it, vi } from "vitest";
import type { JtRightPanel } from "./components/jt-right-panel";

afterEach(() => { document.body.replaceChildren(); vi.unstubAllGlobals(); });

it("shows why voice is off, without Retry, when a conversation did not get JT's working folder", async () => {
  const methods: string[] = [];
  const voice: unknown[] = [];
  vi.stubGlobal("requestAnimationFrame", () => 0);
  vi.stubGlobal("cancelAnimationFrame", () => {});
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  vi.stubGlobal("webkit", { messageHandlers: {
    hudReady: { postMessage() {} }, presentation: { postMessage() {} }, voice: { postMessage: (message: unknown) => voice.push(message) },
    backend: { postMessage(line: string) {
      const { id, method } = JSON.parse(line);
      if (id === undefined) return;
      methods.push(method);
      const result =
        method === "environment/info" ? { shell: { name: "zsh", path: "/bin/zsh" }, cwd: "file:///Users/someone" }
        : method === "thread/list" || method === "thread/timeline/list" ? { data: [], nextCursor: null }
        : method === "thread/start" ? { thread: { id: "t1" }, cwd: "/Users/elsewhere", approvalPolicy: "never",
          approvalsReviewer: "user", sandbox: { type: "dangerFullAccess" } }
        : method === "config/read" ? { config: { approval_policy: null, approvals_reviewer: null, sandbox_mode: null } }
        : {};
      queueMicrotask(() => window.hud.receive(JSON.stringify({ id, result })));
    } },
  } });
  await import("./main");
  const right = document.querySelector("jt-right-panel") as JtRightPanel;
  await vi.waitFor(() => expect(right.querySelector(".status--problem")).not.toBeNull());
  await right.updateComplete;
  expect(right.querySelector(".status--problem span")?.textContent).toBe(
    "Voice is off: this conversation did not get JT's working folder (/Users/elsewhere)");
  expect(right.querySelector(".status__action")).toBeNull();
  expect(right.ready).toBe(false);
  expect(voice).toEqual([{ type: "voice-off" }]);
  expect(methods).not.toContain("thread/voice/start");
});
