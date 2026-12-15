import { afterEach, expect, it, vi } from "vitest";
import type { JtComposer } from "./components/jt-composer";
import type { JtRightPanel } from "./components/jt-right-panel";
import type { JtLeftPanel } from "./components/jt-left-panel";
import { saveStoredActiveConversation } from "./conversations/page-state";

afterEach(() => { document.body.replaceChildren(); vi.unstubAllGlobals(); localStorage.clear(); });

it("wires restored selection, voice readiness, New, and draft ownership through the HUD", async () => {
  localStorage.clear();
  saveStoredActiveConversation("older");
  const requests: { id: number; method: string; params: { threadId?: string; sectionId?: string; text?: string; cursor?: string } }[] = [];
  let nextThread = 0;
  const settings = { cwd: "/Users/some one", approvalPolicy: "on-request", sandbox: { type: "readOnly", networkAccess: false } };
  const hudReady = vi.fn();
  const reply = (id: number, result: unknown = {}) => window.hud.receive(JSON.stringify({ id, result }));
  // Layout is outside this interaction test; the test document has no scrolling or media queries.
  vi.stubGlobal("requestAnimationFrame", () => 0);
  vi.stubGlobal("cancelAnimationFrame", () => {});
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  const voice: { type: string; threadId?: string }[] = [];
  // The shell connects voice as soon as the page asks for it.
  const connected = (threadId: string) => window.hudConnection.receive({ threadId, state: { kind: "connected", threadId } });
  vi.stubGlobal("webkit", { messageHandlers: {
    hudReady: { postMessage: hudReady },
    voice: { postMessage(message: { type: string; threadId?: string }) {
      voice.push(message);
      if (message.type === "voice-on") queueMicrotask(() => connected(message.threadId!));
    } },
    backend: { postMessage(line: string) {
      const request = JSON.parse(line);
      if (!request.id) return;
      requests.push(request);
      queueMicrotask(() => {
        const { id, method, params } = request;
        if (method === "thread/voice/appendText") return;
        if (method === "thread/search") {
          if (params.cursor) return; // Keep the next page pending to exercise the control.
          reply(id, {
            data: Array.from({ length: 50 }, (_, i) => ({ thread: { id: `s${i}`, name: `Match ${i}`, preview: "" } })),
            nextCursor: "search-next",
          });
        } else if (method === "thread/list") {
          reply(id, { data: [], nextCursor: null });
        } else if (method === "environment/info") {
          reply(id, { shell: { name: "zsh", path: "/bin/zsh" }, cwd: "file:///Users/some%20one" });
        } else if (method === "thread/start") {
          reply(id, { thread: { id: `new-${++nextThread}` }, ...settings });
        } else if (method === "thread/resume") {
          reply(id, settings);
        } else if (method === "thread/timeline/list") {
          reply(id, { data: [], nextCursor: null });
        } else if (method === "config/read") {
          reply(id, { config: { approval_policy: "on-request", approvals_reviewer: "auto_review",
            sandbox_mode: null, default_permissions: ":workspace" } });
        } else {
          reply(id);
        }
      });
    } },
  } });
  await import("./main");
  const right = document.querySelector("jt-right-panel") as JtRightPanel;
  const left = document.querySelector("jt-left-panel") as JtLeftPanel;
  await vi.waitFor(() => expect(right.ready).toBe(true));
  expect(requests.find((request) => request.method === "thread/resume")?.params).toEqual({
    threadId: "older", cwd: "/Users/some one",
  });
  expect(right.permission?.defaultMode).toBe("workspace");
  const composer = right.querySelector("jt-composer") as JtComposer;
  const field = composer.querySelector("textarea")!;
  expect(left.inert && right.inert).toBe(true);
  window.hudPresentation.receive({ panelsOpen: true });
  expect(left.inert || right.inert).toBe(false);
  expect(hudReady).toHaveBeenCalledTimes(1);
  const type = (text: string) => {
    field.value = text;
    field.dispatchEvent(new Event("input", { bubbles: true }));
  };
  const newChat = () => left.dispatchEvent(new CustomEvent("new-conversation"));
  const openOlder = () => left.dispatchEvent(new CustomEvent("row-action", { detail: {
    action: "open", row: { id: "older", archived: false, draft: false },
  } }));

  type("draft in older");
  newChat();
  newChat(); // A second click joins the pending creation.
  await vi.waitFor(() => expect(nextThread).toBe(1));
  await vi.waitFor(() => expect(right.ready).toBe(true));
  expect(requests.find((request) => request.method === "thread/start")?.params).toEqual({
    cwd: "/Users/some one", approvalPolicy: "on-request", approvalsReviewer: "auto_review", permissions: ":workspace",
  });
  expect(field.value).toBe("");
  newChat();
  expect(nextThread).toBe(1); // Reuse a genuinely empty conversation.
  type("first message");
  field.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
  const send = requests.find((request) => request.method === "thread/voice/appendText")!;
  expect(send.params.threadId).toBe("new-1");
  type("next message");
  reply(send.id);
  await vi.waitFor(() => expect(field.value).toBe("next message"));
  // Flush the acknowledgement before New; it makes this conversation nonempty.
  await Promise.resolve();
  newChat();
  await vi.waitFor(() => expect(nextThread).toBe(2));
  await vi.waitFor(() => expect(right.ready).toBe(true));
  expect(field.value).toBe("");
  type("unsent draft in new conversation");
  openOlder();
  await vi.waitFor(() => expect(right.ready).toBe(true));
  expect(field.value).toBe("draft in older");
  expect(JSON.parse(localStorage.getItem("jt:conversations:active")!)).toBe("older");
  const draftRow = left.list.recents.find((row) => row.id === "new-2");
  expect(draftRow).toMatchObject({ draft: true, active: false });
  left.dispatchEvent(new CustomEvent("row-action", { detail: { action: "open", row: draftRow } }));
  await vi.waitFor(() => expect(right.ready).toBe(true));
  expect(field.value).toBe("unsent draft in new conversation");
  openOlder();
  await vi.waitFor(() => expect(right.ready).toBe(true));
  field.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
  const failedSend = requests.filter((request) => request.method === "thread/voice/appendText").at(-1)!;
  newChat();
  await vi.waitFor(() => expect(field.value).toBe("unsent draft in new conversation"));
  expect(nextThread).toBe(2);
  expect(requests.filter((request) => request.method === "thread/resume")
    .every((request) => request.params.threadId === "older")).toBe(true);
  window.hud.receive(JSON.stringify({ id: failedSend.id, error: { message: "old send failed" } }));
  await Promise.resolve();
  await Promise.resolve();
  expect(composer.querySelector(".composer-failure")).toBeNull();
  openOlder();
  await vi.waitFor(() => expect(composer.querySelector(".composer-failure")?.textContent).toContain("draft in older"));
  // Refused while its conversation was off screen: the failure line holds it, the composer stays blank.
  expect(field.value).toBe("");
  composer.querySelector<HTMLButtonElement>(".composer-failure .composer-retry")!.click();
  const retry = requests.filter((request) => request.method === "thread/voice/appendText").at(-1)!;
  expect(retry).toMatchObject({ method: "thread/voice/appendText", params: { threadId: "older", text: "draft in older" } });
  reply(retry.id);
  await vi.waitFor(() => expect(composer.querySelector(".composer-failure")).toBeNull());

  left.dispatchEvent(new CustomEvent("search", { detail: "match" }));
  await vi.waitFor(() => expect(left.list.search?.rows).toHaveLength(50));
  const more = left.querySelector<HTMLButtonElement>(".sidebar-session-pagination__button")!;
  more.click();
  more.click();
  await vi.waitFor(() => expect(more.disabled).toBe(true));
  expect(requests.filter((request) => request.method === "thread/search")).toHaveLength(2);
  const nextPage = requests.at(-1)!;
  expect(nextPage).toMatchObject({ method: "thread/search", params: { cursor: "search-next" } });
  reply(nextPage.id, { data: [{ thread: { id: "s50", name: "Match 50", preview: "" } }], nextCursor: null });
  await vi.waitFor(() => expect(left.list.search?.rows).toHaveLength(51));
  expect(left.querySelector(".sidebar-session-pagination__button")).toBeNull();
  const voiceThread = voice.filter((message) => message.type === "voice-on").at(-1)!.threadId!;
  right.notice = { message: "Microphone unavailable" };
  window.hudConnection.receive({ threadId: voiceThread, state: {
    kind: "failed", message: "Incorrect API key provided", retry: true,
  } });
  await right.updateComplete;
  expect(right.ready).toBe(false);
  expect(right.textContent).toContain("Incorrect API key provided");
  expect(right.textContent).toContain("Microphone unavailable");
  [...right.querySelectorAll<HTMLButtonElement>(".status__action")].find((button) => button.textContent === "Retry")!.click();
  expect(voice.at(-1)).toEqual({ type: "voice-retry" });
  connected(voiceThread);
  await vi.waitFor(() => expect(right.ready).toBe(true));
  expect(right.recovery).toBeNull();
  expect(right.textContent).not.toContain("Incorrect API key provided");
  expect(right.textContent).toContain("Microphone unavailable");

});
