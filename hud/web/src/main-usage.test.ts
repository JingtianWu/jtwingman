import { afterEach, expect, it, vi } from "vitest";
import type { JtLeftPanel } from "./components/jt-left-panel";
import type { UsageReportResponse } from "./protocol/v2/UsageReportResponse";

afterEach(() => {
  document.body.replaceChildren();
  vi.unstubAllGlobals();
  Reflect.deleteProperty(HTMLDialogElement.prototype, "showModal");
  Reflect.deleteProperty(HTMLDialogElement.prototype, "close");
});

it("the Settings menu's Usage item opens the usage view", async () => {
  const asked: { method: string; params: unknown }[] = [];
  const empty: UsageReportResponse = {
    days: 30, source: null, generatedAt: 0, overview: null, models: [], sources: [], tools: [], activity: null, notable: [],
  };
  vi.stubGlobal("requestAnimationFrame", () => 0);
  vi.stubGlobal("cancelAnimationFrame", () => {});
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  HTMLDialogElement.prototype.showModal = function () {
    this.open = true;
  };
  HTMLDialogElement.prototype.close = function () {
    this.open = false;
  };
  vi.stubGlobal("webkit", { messageHandlers: {
    hudReady: { postMessage() {} }, presentation: { postMessage() {} }, voice: { postMessage() {} },
    backend: { postMessage(line: string) {
      const { id, method, params } = JSON.parse(line);
      if (id === undefined) return;
      asked.push({ method, params });
      const result =
        method === "environment/info" ? { shell: { name: "zsh", path: "/bin/zsh" }, cwd: "file:///Users/someone" }
        : method === "thread/list" || method === "thread/timeline/list" ? { data: [], nextCursor: null }
        : method === "thread/start" ? { thread: { id: "t1" }, cwd: "/Users/someone", approvalPolicy: "never",
          approvalsReviewer: "user", sandbox: { type: "dangerFullAccess" } }
        : method === "config/read" ? { config: { approval_policy: null, approvals_reviewer: null, sandbox_mode: null } }
        : method === "usage/report" ? empty
        : {};
      queueMicrotask(() => window.hud.receive(JSON.stringify({ id, result })));
    } },
  } });
  await import("./main");
  const left = document.querySelector("jt-left-panel") as JtLeftPanel;
  await vi.waitFor(() => expect(left.querySelector(".sidebar-footer-bar__settings")).not.toBeNull());

  left.querySelector<HTMLButtonElement>(".sidebar-footer-bar__settings")!.click();
  await left.updateComplete;
  const menu = left.querySelector("jt-menu") as HTMLElement & { updateComplete: Promise<boolean> };
  await menu.updateComplete;
  // Usage sits right under Models.
  const items = [...left.querySelectorAll<HTMLButtonElement>("[role=menuitem]")];
  expect(items.slice(0, 2).map((item) => item.textContent?.trim())).toEqual(["Models…", "Usage…"]);
  items[1].click();

  await vi.waitFor(() => expect(document.querySelector("dialog.jt-modal--usage")?.textContent)
    .toContain("No usage in the last 30 days."));
  expect(asked.filter(({ method }) => method === "usage/report")).toEqual([{ method: "usage/report", params: { days: 30 } }]);
});
