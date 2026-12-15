import { afterEach, expect, it, vi } from "vitest";
import type { JtRightPanel } from "./components/jt-right-panel";

afterEach(() => { document.body.replaceChildren(); vi.unstubAllGlobals(); });

it("answers the conversation's approval requests and its background work's in the panel, and refuses requests it cannot answer", async () => {
  const sent: {
    id?: unknown; result?: unknown; error?: { message: string }; method?: string; params?: Record<string, unknown>;
  }[] = [];
  let answerRespond: (() => void) | null = null;
  vi.stubGlobal("requestAnimationFrame", () => 0);
  vi.stubGlobal("cancelAnimationFrame", () => {});
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  vi.stubGlobal("webkit", { messageHandlers: {
    hudReady: { postMessage() {} }, presentation: { postMessage() {} }, voice: { postMessage() {} },
    backend: { postMessage(line: string) {
      const message = JSON.parse(line);
      sent.push(message);
      const { id, method } = message;
      if (id === undefined || method === undefined) return;
      if (method === "delegation/respond") {
        // The answer is held until the test lets it through.
        answerRespond = () => queueMicrotask(() => window.hud.receive(JSON.stringify({ id, result: {} })));
        return;
      }
      const result =
        method === "environment/info" ? { shell: { name: "zsh", path: "/bin/zsh" }, cwd: "file:///Users/someone" }
        : method === "thread/list" || method === "thread/timeline/list" ? { data: [], nextCursor: null }
        : method === "thread/start" ? { thread: { id: "t1" }, cwd: "/Users/someone", approvalPolicy: "on-request",
          sandbox: { type: "readOnly", networkAccess: false } }
        : method === "config/read" ? { config: { approval_policy: null, approvals_reviewer: null, sandbox_mode: null } }
        : {};
      queueMicrotask(() => window.hud.receive(JSON.stringify({ id, result })));
    } },
  } });
  await import("./main");
  const right = document.querySelector("jt-right-panel") as JtRightPanel;
  await vi.waitFor(() => expect(sent.some((message) => message.method === "thread/start")).toBe(true));
  await new Promise((resolve) => setTimeout(resolve));

  const request = (id: number, threadId: string) => JSON.stringify({
    id,
    method: "item/commandExecution/requestApproval",
    params: { kind: "command", threadId, turnId: "turn", itemId: `call-${id}`, startedAtMs: 0, environmentId: "local",
      command: `touch file-${id}`, availableDecisions: ["accept", "decline"] },
  });
  window.hud.receive(request(100, "t1"));
  window.hud.receive(request(101, "t1"));
  // Another conversation's request waits there.
  window.hud.receive(request(102, "elsewhere"));
  await right.updateComplete;
  await vi.waitFor(() => expect(right.querySelector(".approval__command")?.textContent).toBe("touch file-100"));
  expect(right.querySelector(".approval__queue")?.textContent).toBe("2 waiting");

  right.querySelector<HTMLButtonElement>(".approval__action")!.click();
  expect(sent.at(-1)).toEqual({ id: 100, result: { decision: "accept" } });
  await vi.waitFor(() => expect(right.querySelector(".approval__command")?.textContent).toBe("touch file-101"));

  // The shell did not send that answer, as the user had not just pressed anything: it waits again.
  window.hud.receive(JSON.stringify({ method: "jt/answerRefused", params: { requestId: 100, message: "Press the button yourself." } }));
  await vi.waitFor(() => expect(right.querySelector(".approval__queue")?.textContent).toBe("2 waiting"));
  expect(document.querySelector(".app-toast__message")?.textContent).toBe("Press the button yourself.");
  window.hud.receive(JSON.stringify({ method: "serverRequest/resolved", params: { threadId: "t1", requestId: 100 } }));
  await vi.waitFor(() => expect(right.querySelector(".approval__command")?.textContent).toBe("touch file-101"));

  // Answered elsewhere, cancelled or its turn ended: the backend says it is resolved.
  window.hud.receive(JSON.stringify({ method: "serverRequest/resolved", params: { threadId: "t1", requestId: 101 } }));
  await vi.waitFor(() => expect(right.querySelector(".approval")).toBeNull());

  window.hud.receive(JSON.stringify({ id: 103, method: "item/tool/call", params: { threadId: "t1" } }));
  expect(sent.at(-1)).toEqual({ id: 103, error: { code: -32601, message: "JT's HUD cannot answer \"item/tool/call\"" } });

  // What this conversation's background work waits on is answered in the panel too, through
  // delegation/respond; another conversation's stays there.
  const waiting = (id: string, threadId: string, title: string) => ({
    id, executor: "codex", threadId, instruction: "Fix the failing build", status: "waiting",
    lastMessage: null, lastError: null, holder: "agent", resumeObservationRequired: false, goal: null,
    createdAt: 1, updatedAt: 1,
    waitingFor: [{ id: "req_1", title, options: [
      { id: "1", name: "Allow", kind: "allowOnce" },
      { id: "2", name: "Reject", kind: "rejectOnce" },
    ] }],
  });
  const updated = (delegation: unknown) =>
    window.hud.receive(JSON.stringify({ method: "delegation/updated", params: { delegation } }));
  updated(waiting("dlg_9", "elsewhere", "Push to origin"));
  updated(waiting("dlg_1", "t1", "Run cargo test"));
  const buttons = () => [...right.querySelectorAll<HTMLButtonElement>("jt-approval .approval__action")];
  await vi.waitFor(() => expect(right.querySelector(".approval__title")?.textContent).toBe("Run cargo test"));
  expect(right.querySelector(".approval__queue")).toBeNull();
  expect(buttons().map((button) => button.textContent)).toEqual(["Allow", "Reject"]);

  buttons()[0].click();
  expect(sent.at(-1)).toMatchObject({ method: "delegation/respond", params: { id: "dlg_1", requestId: "req_1", optionId: "1" } });
  await vi.waitFor(() => expect(buttons().every((button) => button.disabled)).toBe(true));
  buttons()[1].click();
  expect(sent.filter(({ method }) => method === "delegation/respond")).toHaveLength(1);

  // The work goes on: its change arrives and the request leaves the panel.
  answerRespond!();
  updated({ ...waiting("dlg_1", "t1", "Run cargo test"), status: "running", waitingFor: [], updatedAt: 2 });
  await vi.waitFor(() => expect(right.querySelector(".approval")).toBeNull());
});
