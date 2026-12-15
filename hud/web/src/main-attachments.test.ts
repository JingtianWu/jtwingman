import { afterEach, expect, it, vi } from "vitest";
import type { JtComposer } from "./components/jt-composer";
import type { JtRightPanel } from "./components/jt-right-panel";

afterEach(() => { document.body.replaceChildren(); vi.unstubAllGlobals(); localStorage.clear(); });

type Request = { id: number; method: string; params: Record<string, unknown> };

it("shows a message at once, replaces it with its record, and offers Retry when its session ends first", async () => {
  const requests: Request[] = [];
  const settings = { cwd: "/Users/some one", approvalPolicy: "on-request", sandbox: { type: "readOnly", networkAccess: false } };
  const limits = { maxFiles: 20, maxFileBytes: 50 * 1024 * 1024, maxImageBytes: 10 * 1024 * 1024 };
  const receive = (message: unknown) => window.hud.receive(JSON.stringify(message));
  const session = "s1";
  // The shell connects voice as soon as the page asks for it.
  const connected = (threadId: string) => window.hudConnection.receive({ threadId, state: { kind: "connected", threadId } });
  vi.stubGlobal("requestAnimationFrame", () => 0);
  vi.stubGlobal("cancelAnimationFrame", () => {});
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  vi.stubGlobal("webkit", { messageHandlers: {
    hudReady: { postMessage() {} },
    presentation: { postMessage() {} },
    voice: { postMessage(message: { type: string; threadId?: string }) {
      if (message.type === "voice-on") queueMicrotask(() => connected(message.threadId!));
    } },
    backend: { postMessage(line: string) {
      const request = JSON.parse(line) as Request;
      if (!request.id) return;
      requests.push(request);
      const { id, method, params } = request;
      // Sending is answered by the test.
      if (method === "thread/voice/appendText") return;
      queueMicrotask(() => {
        if (method === "environment/info") {
          receive({ id, result: { shell: { name: "zsh", path: "/bin/zsh" }, cwd: "file:///Users/some%20one" } });
        } else if (method === "thread/voice/attachmentLimits") {
          receive({ id, result: limits });
        } else if (method === "thread/list" || method === "thread/timeline/list") {
          receive({ id, result: { data: [], nextCursor: null } });
        } else if (method === "thread/start") {
          receive({ id, result: { thread: { id: "t1" }, ...settings } });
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
  expect(right.attachmentLimits).toEqual(limits);
  const composer = right.querySelector("jt-composer") as JtComposer;
  const chat = () => right.querySelector("jt-chat")!;
  const field = composer.querySelector("textarea")!;
  const send = (text: string) => {
    field.value = text;
    field.dispatchEvent(new Event("input", { bubbles: true }));
    field.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
    return requests.filter((request) => request.method === "thread/voice/appendText").at(-1)!;
  };
  const shownFiles = () => [...chat().querySelectorAll(".chat-assistant-attachment-card__title")].map((name) => name.textContent);

  composer.addFiles([new File(["hello"], "notes.txt", { type: "text/plain" })]);
  await vi.waitFor(() => expect(composer.querySelector(".chat-attachment-file__name")?.textContent).toBe("notes.txt"));
  await composer.updateComplete;
  const first = send("What is in it?");

  expect(first.params).toEqual({
    threadId: "t1",
    clientUserMessageId: expect.any(String),
    text: "What is in it?",
    role: "user",
    requestResponse: true,
    attachments: [{ name: "notes.txt", mimeType: "text/plain", data: "data:text/plain;base64,aGVsbG8=" }],
  });
  await vi.waitFor(() => expect(shownFiles()).toEqual(["notes.txt"]));
  expect(right.status).toBe("Sending message…");

  receive({ id: first.id, result: {} });
  await vi.waitFor(() => expect(composer.querySelector(".chat-attachment-file__name")).toBeNull());
  const clientId = first.params.clientUserMessageId as string;
  const block = '<file name="notes.txt" mime="text/plain" path="/data/attachments/t1/a1/notes.txt">\nhello\n</file>';
  receive({ method: "item/completed", params: { threadId: "t1", turnId: "turn", completedAtMs: 1, item: {
    type: "userMessage", id: "user-1", clientId, content: [
      { type: "text", text: "What is in it?", text_elements: [] },
      {
        type: "text",
        text: block,
        text_elements: [{ byteRange: { start: 0, end: new TextEncoder().encode(block).length }, placeholder: "[File: notes.txt]" }],
      },
    ],
  } } });
  receive({ method: "thread/voice/item/completed", params: { threadId: "t1", item: {
    id: "promotion-1", voiceSessionId: session, createdAtMs: 2,
    type: "bemItemPromoted", turnId: "turn", itemId: "user-1", presentation: { type: "wholeItem" },
  } } });

  // One message, now the record, and the status line is back.
  await vi.waitFor(() => expect(right.status).toBe("connected"));
  expect(shownFiles()).toEqual(["notes.txt"]);
  expect(chat().querySelectorAll(".chat-group.user")).toHaveLength(1);

  const second = send("And now?");
  receive({ id: second.id, result: {} });
  await Promise.resolve();
  // The voice session ends before the message is recorded.
  window.hudConnection.ended("t1");
  window.hudConnection.receive({ threadId: "t1", state: { kind: "reconnecting", cause: "disconnected" } });
  await vi.waitFor(() => expect(chat().querySelector(".chat-send-status")?.textContent).toContain("Not sent"));
  connected("t1");
  await vi.waitFor(() => expect(chat().querySelector<HTMLButtonElement>(".chat-send-status__retry")!.disabled).toBe(false));

  chat().querySelector<HTMLButtonElement>(".chat-send-status__retry")!.click();
  const retry = requests.filter((request) => request.method === "thread/voice/appendText").at(-1)!;
  expect(retry.params).toMatchObject({ threadId: "t1", text: "And now?", requestResponse: true });
  expect(retry.params.clientUserMessageId).not.toBe(second.params.clientUserMessageId);
  await vi.waitFor(() => expect(chat().querySelector(".chat-send-status")).toBeNull());
  expect(right.status).toBe("Sending message…");
});
