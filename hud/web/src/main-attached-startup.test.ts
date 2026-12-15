import { afterEach, expect, it, vi } from "vitest";
import type { JtRightPanel } from "./components/jt-right-panel";
import { saveStoredActiveConversation } from "./conversations/page-state";

afterEach(() => { document.body.replaceChildren(); vi.unstubAllGlobals(); localStorage.clear(); });

type Request = { id: number; method: string; params: Record<string, unknown> };

// A page load attaches to the backend that kept running: the conversation the last page had open
// is still loaded there, with its history, and its work goes on. The page rejoins it as it is.
it("starts against a running backend whose conversation is already loaded", async () => {
  saveStoredActiveConversation("loaded");
  const requests: Request[] = [];
  const settings = { cwd: "/Users/some one", approvalPolicy: "on-request", sandbox: { type: "readOnly", networkAccess: false } };
  const receive = (message: unknown) => window.hud.receive(JSON.stringify(message));
  const voice: { type: string; threadId?: string }[] = [];
  const connected = (threadId: string) => window.hudConnection.receive({ threadId, state: { kind: "connected", threadId } });
  const segment = (id: string, role: "user" | "assistant", text: string, at: number) =>
    ({ id, voiceSessionId: "earlier-session", createdAtMs: at, type: "transcriptSegment", role, text });
  vi.stubGlobal("requestAnimationFrame", () => 0);
  vi.stubGlobal("cancelAnimationFrame", () => {});
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  vi.stubGlobal("webkit", { messageHandlers: {
    hudReady: { postMessage() {} },
    presentation: { postMessage() {} },
    voice: { postMessage(message: { type: string; threadId?: string }) {
      voice.push(message);
      if (message.type === "voice-on") queueMicrotask(() => connected(message.threadId!));
    } },
    backend: { postMessage(line: string) {
      const request = JSON.parse(line) as Request;
      if (!request.id) return;
      requests.push(request);
      const { id, method } = request;
      queueMicrotask(() => {
        if (method === "environment/info") {
          receive({ id, result: { shell: { name: "zsh", path: "/bin/zsh" }, cwd: "file:///Users/some%20one" } });
        } else if (method === "thread/list") {
          receive({ id, result: { data: [{ id: "loaded", name: "Still loaded", preview: "" }], nextCursor: null } });
        } else if (method === "thread/resume") {
          // A loaded conversation is rejoined: the reply is the running one's.
          receive({ id, result: { thread: { id: "loaded" }, ...settings } });
        } else if (method === "thread/timeline/list") {
          receive({ id, result: {
            data: [{ type: "realtime", position: 0, item: segment("before", "user", "Before the reload", 1000) }],
            nextCursor: null,
          } });
        } else if (method === "config/read") {
          receive({ id, result: { config: { approval_policy: null, approvals_reviewer: null, sandbox_mode: null } } });
        } else {
          receive({ id, result: {} });
        }
      });
    } },
  } });
  await import("./main");
  const right = document.querySelector("jt-right-panel") as JtRightPanel;
  await vi.waitFor(() => expect(right.ready).toBe(true));

  expect(requests.filter((request) => request.method === "thread/resume").map((request) => request.params))
    .toEqual([{ threadId: "loaded", cwd: "/Users/some one" }]);
  expect(requests.some((request) => request.method === "thread/start")).toBe(false);
  expect(voice.filter((message) => message.type === "voice-on")).toEqual([{ type: "voice-on", threadId: "loaded" }]);
  await vi.waitFor(() => expect(right.rows.map((row) => row.kind === "said" ? row.text : row.kind))
    .toEqual(["Before the reload"]));

  // The running conversation's next words reach the new page.
  receive({ method: "thread/voice/item/completed", params: {
    threadId: "loaded", item: segment("after", "assistant", "After the reload", 2000),
  } });
  await vi.waitFor(() => expect(right.rows.map((row) => row.kind === "said" ? row.text : row.kind))
    .toEqual(["Before the reload", "After the reload"]));
  expect(right.status).toBe("connected");
});
