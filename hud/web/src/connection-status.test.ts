import { afterAll, beforeAll, expect, it, vi } from "vitest";
import type { JtComposer } from "./components/jt-composer";
import type { JtRightPanel } from "./components/jt-right-panel";
import type { ConnectionState } from "./conversations/session-switch";

// One page showing what the shell reports about the voice connection.
const voice: { type: string; threadId?: string }[] = [];
const requests: { method: string; params: { threadId?: string; text?: string } }[] = [];
let right: JtRightPanel;

const receive = (message: unknown) => window.hud.receive(JSON.stringify(message));
const report = (state: ConnectionState, threadId = "t1") => window.hudConnection.receive({ threadId, state });

async function shown() {
  await right.updateComplete;
  const lines = [...right.querySelectorAll(".status")].map((line) => line.querySelector("span")?.textContent ?? line.textContent);
  const buttons = [...right.querySelectorAll(".status__action")].map((button) => button.textContent);
  return { lines, buttons, ready: right.ready };
}

beforeAll(async () => {
  vi.stubGlobal("requestAnimationFrame", () => 0);
  vi.stubGlobal("cancelAnimationFrame", () => {});
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  vi.stubGlobal("webkit", { messageHandlers: {
    hudReady: { postMessage() {} }, presentation: { postMessage() {} },
    voice: { postMessage(message: { type: string; threadId?: string }) { voice.push(message); } },
    backend: { postMessage(line: string) {
      const { id, method, params } = JSON.parse(line);
      if (id === undefined) return;
      requests.push({ method, params });
      queueMicrotask(() => {
        if (method === "thread/list" || method === "thread/timeline/list") {
          return receive({ id, result: { data: [], nextCursor: null } });
        }
        if (method === "environment/info") {
          return receive({ id, result: { shell: { name: "zsh", path: "/bin/zsh" }, cwd: "file:///Users/someone" } });
        }
        if (method === "thread/start") {
          return receive({ id, result: { thread: { id: "t1" }, cwd: "/Users/someone", approvalPolicy: "on-request",
            sandbox: { type: "readOnly", networkAccess: false } } });
        }
        if (method === "config/read") {
          return receive({ id, result: { config: { approval_policy: null, approvals_reviewer: null, sandbox_mode: null } } });
        }
        receive({ id, result: {} });
      });
    } },
  } });
  await import("./main");
  right = document.querySelector("jt-right-panel") as JtRightPanel;
  await vi.waitFor(() => expect(voice).toEqual([{ type: "voice-on", threadId: "t1" }]));
});
afterAll(() => vi.unstubAllGlobals());

it("shows connecting until the shell reports the session ready", async () => {
  expect(await shown()).toEqual({ lines: ["connecting…"], buttons: [], ready: false });
  report({ kind: "connected", threadId: "t1" });
  expect(await shown()).toEqual({ lines: ["connected"], buttons: [], ready: true });
});

it.each([
  ["disconnected", "Disconnected — reconnecting…"],
  ["playback", "Audio playback failed — reconnecting…"],
] as const)("names why it is reconnecting: %s", async (cause, line) => {
  report({ kind: "reconnecting", cause });
  expect(await shown()).toEqual({ lines: [line], buttons: [], ready: false });
});

it("waits for the network without a Retry that cannot act", async () => {
  report({ kind: "waitingForNetwork" });
  expect(await shown()).toEqual({ lines: ["Waiting for network…"], buttons: [], ready: false });
});

it("offers Retry only when the shell says it can act, and Retry asks the shell", async () => {
  report({ kind: "failed", message: "Incorrect API key provided", retry: false });
  expect(await shown()).toEqual({ lines: ["Incorrect API key provided"], buttons: [], ready: false });
  report({ kind: "failed", message: "Voice did not become ready in time.", retry: true });
  expect(await shown()).toEqual({ lines: ["Voice did not become ready in time."], buttons: ["Retry"], ready: false });
  (right.querySelector(".status__action") as HTMLButtonElement).click();
  expect(voice.at(-1)).toEqual({ type: "voice-retry" });
  report({ kind: "connected", threadId: "t1" });
  expect(await shown()).toEqual({ lines: ["connected"], buttons: [], ready: true });
});

it("ignores reports about a conversation voice is not on", async () => {
  report({ kind: "waitingForNetwork" }, "elsewhere");
  expect(await shown()).toEqual({ lines: ["connected"], buttons: [], ready: true });
});

const composer = () => right.querySelector("jt-composer") as JtComposer;
const sent = () => requests.filter((request) => request.method === "thread/voice/appendText")
  .map(({ params }) => ({ threadId: params.threadId, text: params.text }));
async function typeAndSend(text: string) {
  await composer().updateComplete;
  const field = composer().querySelector("textarea")!;
  field.value = text;
  field.dispatchEvent(new Event("input", { bubbles: true }));
  field.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
}
const settled = () => new Promise((resolve) => setTimeout(resolve, 0));

it("a dormant session shows no problem and keeps the composer open", async () => {
  const commands = voice.length;
  report({ kind: "dormant" });
  expect(await shown()).toEqual({ lines: ["connected"], buttons: [], ready: true });
  await composer().updateComplete;
  expect(composer().ready).toBe(true);
  // Resting is not retried: nothing is asked of the shell until the user talks or types.
  expect(voice.slice(commands)).toEqual([]);
});

it("typing while dormant wakes voice and sends once connected", async () => {
  report({ kind: "dormant" });
  const commands = voice.length;
  const before = sent().length;
  await typeAndSend("are you there?");
  await settled();
  expect(voice.slice(commands)).toEqual([{ type: "voice-retry" }]);
  expect(sent().slice(before)).toEqual([]);
  expect(right.pending.map((message) => [message.text, message.state])).toContainEqual(["are you there?", "sending"]);

  report({ kind: "connecting" });
  await settled();
  expect(sent().slice(before)).toEqual([]);

  report({ kind: "connected", threadId: "t1" });
  await vi.waitFor(() => expect(sent().slice(before)).toEqual([{ threadId: "t1", text: "are you there?" }]));
  report({ kind: "connected", threadId: "t1" });
  await settled();
  expect(sent().slice(before)).toHaveLength(1);
  expect(voice.slice(commands)).toEqual([{ type: "voice-retry" }]);
});

it("a message waiting for voice is not sent if its voice session ends first", async () => {
  report({ kind: "dormant" });
  const before = sent().length;
  await typeAndSend("still there?");
  await settled();
  window.hudConnection.ended("t1");
  report({ kind: "reconnecting", cause: "disconnected" });
  await settled();
  expect(right.pending.find((message) => message.text === "still there?")?.state).toBe("notSent");

  report({ kind: "connected", threadId: "t1" });
  await settled();
  expect(sent().slice(before)).toEqual([]);
});
