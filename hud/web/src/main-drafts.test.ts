import { afterEach, expect, it, vi } from "vitest";
import type { JtRightPanel } from "./components/jt-right-panel";

afterEach(() => { document.body.replaceChildren(); vi.unstubAllGlobals(); });

const drafting = (requestId: string | null, body: string) => ({
  id: "dlg_1", executor: "computer_use", threadId: "t1", instruction: "Write to Ana",
  status: requestId ? "waiting" : "running", lastMessage: null, lastError: null, holder: "agent",
  resumeObservationRequired: false, goal: null, createdAt: 1, updatedAt: 1,
  waitingFor: requestId ? [{ id: requestId, title: "Send this?", options: [
    { id: "1", name: "Approve once", kind: "allowOnce" }, { id: "2", name: "Reject", kind: "rejectOnce" },
  ] }] : [],
  waitingDraft: requestId ? { requestId, hash: `hash of ${body}`, kind: "message", target: "Ana", expiresAt: 1,
    fields: [{ name: "body", value: body }] } : null,
});

it("answers a draft with the hash of the one shown, and shows the work as it stands when it is refused", async () => {
  const requests: { method: string; params: Record<string, unknown> }[] = [];
  let now = drafting("req_1", "See you at 6.");
  let refuse = true;
  vi.stubGlobal("requestAnimationFrame", () => 0);
  vi.stubGlobal("cancelAnimationFrame", () => {});
  vi.stubGlobal("webkit", { messageHandlers: {
    hudReady: { postMessage() {} }, presentation: { postMessage() {} }, voice: { postMessage() {} },
    backend: { postMessage(line: string) {
      const { id, method, params } = JSON.parse(line);
      if (id === undefined || method === undefined) return;
      requests.push({ method, params });
      if (method === "delegation/respond" && refuse) {
        const error = { code: -32600, message: "This draft changed. Read its latest version before deciding." };
        queueMicrotask(() => window.hud.receive(JSON.stringify({ id, error })));
        return;
      }
      const result =
        method === "environment/info" ? { shell: { name: "zsh", path: "/bin/zsh" }, cwd: "file:///Users/someone" }
        : method === "delegation/read" ? { delegation: now, plan: [], actions: [], nextCursor: null }
        : method.endsWith("/list") ? { data: [], nextCursor: null }
        : method === "thread/start" ? { thread: { id: "t1" }, cwd: "/Users/someone", approvalPolicy: "on-request",
          sandbox: { type: "readOnly", networkAccess: false } }
        : method === "config/read" ? { config: { approval_policy: null, approvals_reviewer: null, sandbox_mode: null } }
        : {};
      queueMicrotask(() => window.hud.receive(JSON.stringify({ id, result })));
      if (method === "delegation/respond") {
        queueMicrotask(() => window.hud.receive(JSON.stringify({ method: "delegation/updated", params: { delegation: now } })));
      }
    } },
  } });
  await import("./main");
  const right = document.querySelector("jt-right-panel") as JtRightPanel;
  await vi.waitFor(() => expect(requests.some(({ method }) => method === "thread/start")).toBe(true));
  window.hud.receive(JSON.stringify({ method: "delegation/updated", params: { delegation: now } }));
  const approve = () => right.querySelector<HTMLButtonElement>("jt-draft-review .approval__action--allow")!;
  const body = () => right.querySelector(".task-view__draft-value ~ *, .task-view__draft-field .task-view__draft-value")?.textContent;
  await vi.waitFor(() => expect(approve().disabled).toBe(false), 3000);

  // The agent replaced the draft meanwhile: the answer is refused, and the page shows the new one.
  now = drafting("req_2", "See you at 7.");
  approve().click();
  await vi.waitFor(() => expect(body()).toBe("See you at 7."));
  expect(document.querySelector(".app-toast__message")?.textContent).toContain("This draft changed");
  expect(approve().disabled).toBe(true);

  refuse = false;
  await vi.waitFor(() => expect(approve().disabled).toBe(false), 3000);
  now = drafting(null, "");
  approve().click();
  await vi.waitFor(() => expect(right.querySelector("jt-draft-review")).toBeNull());
  expect(requests.filter(({ method }) => method === "delegation/respond").map(({ params }) => params)).toEqual([
    { id: "dlg_1", requestId: "req_1", optionId: "1", draftHash: "hash of See you at 6." },
    { id: "dlg_1", requestId: "req_2", optionId: "1", draftHash: "hash of See you at 7." },
  ]);
});
