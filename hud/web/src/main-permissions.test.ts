import { afterEach, expect, it, vi } from "vitest";
import type { JtRightPanel } from "./components/jt-right-panel";
import type { JtLeftPanel } from "./components/jt-left-panel";
import { saveStoredActiveConversation } from "./conversations/page-state";

afterEach(() => { document.body.replaceChildren(); vi.unstubAllGlobals(); localStorage.clear(); });

it("reports unreadable defaults, retries without granting Full Access, and displays applied settings", async () => {
  saveStoredActiveConversation("old");
  const requests: { id: number; method: string; params: Record<string, unknown> }[] = [];
  let failConfig = true;
  const settings = { cwd: "/Users/someone", approvalPolicy: "on-request", approvalsReviewer: "user",
    sandbox: { type: "readOnly", networkAccess: false } };
  const receive = (message: unknown) => window.hud.receive(JSON.stringify(message));
  vi.stubGlobal("requestAnimationFrame", () => 0);
  vi.stubGlobal("cancelAnimationFrame", () => {});
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  vi.stubGlobal("webkit", { messageHandlers: {
    hudReady: { postMessage() {} }, presentation: { postMessage() {} }, voice: { postMessage() {} },
    backend: { postMessage(line: string) {
      const request = JSON.parse(line);
      if (request.id === undefined) return;
      requests.push(request);
      queueMicrotask(() => {
        const { id, method } = request;
        if (method === "config/read" && failConfig) {
          receive({ id, error: { code: -32603, message: "Could not read permissions" } });
          return;
        }
        const result = method === "config/read"
          ? { config: { approval_policy: "on-request", approvals_reviewer: "auto_review",
            sandbox_mode: null, default_permissions: ":workspace" } }
          : method === "environment/info" ? { cwd: "file:///Users/someone" }
          : method === "thread/list" || method === "thread/timeline/list" ? { data: [], nextCursor: null }
          : method === "thread/resume" ? settings
          : method === "thread/start" ? { ...settings, thread: { id: "new" } }
          : {};
        receive({ id, result });
      });
    } },
  } });
  await import("./main");
  const right = document.querySelector("jt-right-panel") as JtRightPanel;
  const left = document.querySelector("jt-left-panel") as JtLeftPanel;
  await vi.waitFor(() => expect(right.permission?.mode).toBe("read-only"));
  expect(right.permission?.defaultMode).toBeUndefined();
  expect(document.body.textContent).toContain("Could not read permissions");

  left.dispatchEvent(new CustomEvent("new-conversation"));
  await vi.waitFor(() => expect(requests.filter(({ method }) => method === "config/read")).toHaveLength(2));
  await new Promise((resolve) => setTimeout(resolve));
  expect(requests.some(({ method }) => method === "thread/start")).toBe(false);

  failConfig = false;
  right.dispatchEvent(new CustomEvent("permission-select", { detail: { threadId: "old", mode: "default" } }));
  await vi.waitFor(() => expect(right.permission?.pending).toBe(false));
  expect(requests.find(({ method }) => method === "thread/settings/update")?.params).toEqual({
    threadId: "old", approvalPolicy: "on-request", approvalsReviewer: "auto_review", permissions: ":workspace",
  });
  expect(right.permission).toEqual({ mode: "read-only", defaultMode: "workspace", pending: false });
  receive({ method: "thread/settings/updated", params: { threadId: "old", threadSettings: {
    approvalPolicy: "on-request", approvalsReviewer: "auto_review", sandboxPolicy: {
      type: "workspaceWrite", writableRoots: [], networkAccess: false, excludeTmpdirEnvVar: false, excludeSlashTmp: false,
    },
  } } });
  expect(right.permission?.mode).toBe("workspace");
});
