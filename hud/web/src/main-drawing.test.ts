import { afterEach, expect, it, vi } from "vitest";
import type { JtComposer } from "./components/jt-composer";
import type { JtRightPanel } from "./components/jt-right-panel";
import { saveStoredActiveConversation } from "./conversations/page-state";

afterEach(() => { document.body.replaceChildren(); vi.unstubAllGlobals(); localStorage.clear(); });

it("sends a click in JT's drawing as the user's next message, marked as a click, and keeps the draft", async () => {
  saveStoredActiveConversation("shown");
  const sent: { id: number; params: Record<string, unknown> }[] = [];
  const reply = (id: number, result: unknown = {}) => window.hud.receive(JSON.stringify({ id, result }));
  vi.stubGlobal("requestAnimationFrame", () => 0);
  vi.stubGlobal("cancelAnimationFrame", () => {});
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  const settings = { cwd: "/Users/me", approvalPolicy: "on-request", sandbox: { type: "readOnly", networkAccess: false } };
  vi.stubGlobal("webkit", { messageHandlers: {
    hudReady: { postMessage: () => {} },
    voice: { postMessage(message: { type: string; threadId?: string }) {
      const threadId = message.threadId!;
      if (message.type === "voice-on") {
        queueMicrotask(() => window.hudConnection.receive({ threadId, state: { kind: "connected", threadId } }));
      }
    } },
    backend: { postMessage(line: string) {
      const { id, method, params } = JSON.parse(line);
      if (!id) return;
      if (method === "thread/voice/appendText") { sent.push({ id, params }); return; }
      queueMicrotask(() => reply(id, {
        "thread/list": { data: [], nextCursor: null },
        "thread/timeline/list": { data: [], nextCursor: null },
        "environment/info": { shell: { name: "zsh", path: "/bin/zsh" }, cwd: "file:///Users/me" },
        "thread/resume": settings,
        "config/read": { config: { approval_policy: "on-request", sandbox_mode: null } },
      }[method as string] ?? {}));
    } },
  } });
  await import("./main");
  const right = document.querySelector("jt-right-panel") as JtRightPanel;
  await vi.waitFor(() => expect(right.ready).toBe(true));
  const field = (right.querySelector("jt-composer") as JtComposer).querySelector("textarea")!;
  field.value = "a draft";
  field.dispatchEvent(new Event("input", { bubbles: true }));

  const text = "Tell me about “piston” in the drawing “How a car engine works”.";
  // A drawing left over from another conversation asks nothing here.
  window.hudDrawing.ask({ threadId: "another", text });
  window.hudDrawing.ask({ threadId: "shown", text });
  await vi.waitFor(() => expect(sent).toHaveLength(1));
  expect(sent[0].params).toMatchObject({ threadId: "shown", text, role: "user", requestResponse: true, clicked: true });
  await vi.waitFor(() => expect(right.textContent).toContain(text));
  reply(sent[0].id);
  expect(field.value).toBe("a draft");

  // What the user types is never marked as a click.
  field.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
  await vi.waitFor(() => expect(sent).toHaveLength(2));
  expect(sent[1].params).not.toHaveProperty("clicked");
});
