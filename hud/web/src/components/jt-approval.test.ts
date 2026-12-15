import { afterEach, expect, it, vi } from "vitest";
import "./jt-approval";
import {
  APPROVAL_ANSWER, backgroundRequests, requestKey, RESPOND_REQUEST, type ApprovalAnswer, type BackgroundRequest,
  type JtApproval,
} from "./jt-approval";
import type { ApprovalRequest } from "../state/approvals";
import type { Delegation } from "../protocol/v2/Delegation";
import type { DelegationRequest } from "../protocol/v2/DelegationRequest";
import type { DelegationRespondParams } from "../protocol/v2/DelegationRespondParams";

afterEach(() => document.body.replaceChildren());

async function show(request: ApprovalRequest, pendingCount = 1) {
  const element = document.createElement("jt-approval") as JtApproval;
  element.request = request;
  element.pendingCount = pendingCount;
  const answers: ApprovalAnswer[] = [];
  element.addEventListener(APPROVAL_ANSWER, (event) => answers.push((event as CustomEvent<ApprovalAnswer>).detail));
  document.body.append(element);
  await element.updateComplete;
  const buttons = () => [...element.querySelectorAll<HTMLButtonElement>("button")];
  return { element, answers, buttons };
}

const command: ApprovalRequest = {
  method: "item/commandExecution/requestApproval",
  id: 7,
  params: {
    kind: "command", threadId: "t", turnId: "turn", itemId: "call", startedAtMs: 0, environmentId: "local",
    command: "touch notes.txt", cwd: "/Users/someone", reason: "Write a file",
    availableDecisions: ["accept", { acceptWithExecpolicyAmendment: { execpolicy_amendment: ["touch"] } }, "cancel"],
  },
};

it("shows a command with the decisions the backend offers, in its order, and answers once", async () => {
  const { element, answers, buttons } = await show(command, 2);
  expect(element.querySelector(".approval__title")?.textContent).toBe("Run this command?");
  expect(element.querySelector(".approval__command")?.textContent).toBe("touch notes.txt");
  expect(element.querySelector(".approval__queue")?.textContent).toBe("2 waiting");
  expect(buttons().map((button) => button.textContent)).toEqual(["Allow once", "Always allow touch", "Deny and stop"]);

  buttons()[1].click();
  await element.updateComplete;
  buttons()[0].click();
  expect(answers).toEqual([{ id: 7, result: { decision: { acceptWithExecpolicyAmendment: { execpolicy_amendment: ["touch"] } } } }]);
  expect(buttons().every((button) => button.disabled)).toBe(true);

  // The next request can be answered.
  element.request = { ...command, id: 8 };
  await element.updateComplete;
  // The second click of the double click that answered the last one is not for it.
  buttons()[0].dispatchEvent(new MouseEvent("click", { detail: 2, bubbles: true }));
  expect(answers).toHaveLength(1);
  buttons()[2].click();
  expect(answers.at(-1)).toEqual({ id: 8, result: { decision: "cancel" } });
});

it("answers a tool approval question with the option chosen", async () => {
  const { element, answers, buttons } = await show({
    method: "item/tool/requestUserInput",
    id: "q-1",
    params: {
      threadId: "t", turnId: "turn", itemId: "call", isBlocking: true, autoResolutionMs: null,
      questions: [{
        id: "tool_call_approval_call", header: "Approve tool call?", question: "Allow JT to run the tool \"lookup\"?",
        isOther: false, isSecret: false,
        options: [{ label: "Allow", description: "" }, { label: "Allow for this session", description: "" }, { label: "Deny", description: "" }],
      }],
    },
  });
  expect(element.querySelector(".approval__title")?.textContent).toBe("Approve tool call?");
  buttons()[1].click();
  expect(answers).toEqual([{ id: "q-1", result: { answers: { tool_call_approval_call: { answers: ["Allow for this session"] } } } }]);
});

it("sends typed answers once every question has one", async () => {
  const { element, answers, buttons } = await show({
    method: "item/tool/requestUserInput",
    id: 3,
    params: {
      threadId: "t", turnId: "turn", itemId: "call", isBlocking: true, autoResolutionMs: null,
      questions: [{ id: "name", header: "Name", question: "What should I call it?", isOther: false, isSecret: false, options: null }],
    },
  });
  const send = () => buttons().at(-1)!;
  expect(send().textContent).toBe("Send");
  expect(send().disabled).toBe(true);
  const input = element.querySelector<HTMLInputElement>("input")!;
  input.value = "Notes";
  input.dispatchEvent(new Event("input"));
  await element.updateComplete;
  send().click();
  expect(answers).toEqual([{ id: 3, result: { answers: { name: { answers: ["Notes"] } } } }]);
});

it("grants requested permissions for the turn or the session, or none", async () => {
  const { answers, buttons } = await show({
    method: "item/permissions/requestApproval",
    id: 4,
    params: {
      threadId: "t", turnId: "turn", itemId: "call", environmentId: null, startedAtMs: 0, cwd: "/Users/someone", reason: null,
      permissions: { network: { enabled: true }, fileSystem: null },
    },
  });
  expect(buttons().map((button) => button.textContent)).toEqual(["Allow for this turn", "Allow for this session", "Deny"]);
  buttons()[1].click();
  expect(answers).toEqual([{ id: 4, result: { permissions: { network: { enabled: true } }, scope: "session" } }]);
});

it("clears the visible answer when the next question replaces the previous request", async () => {
  const request: ApprovalRequest = {
    method: "item/tool/requestUserInput", id: 10,
    params: {
      threadId: "t", turnId: "turn", itemId: "call", isBlocking: true, autoResolutionMs: null,
      questions: [{ id: "name", header: "Name", question: "Name?", isOther: false, isSecret: false, options: null }],
    },
  };
  const { element, answers, buttons } = await show(request);
  const input = element.querySelector<HTMLInputElement>("input")!;
  input.value = "First answer";
  input.dispatchEvent(new Event("input"));
  await element.updateComplete;
  buttons()[0].click();

  element.request = { ...request, id: 11 };
  await element.updateComplete;
  const nextInput = element.querySelector<HTMLInputElement>("input")!;
  expect(nextInput.value).toBe("");
  expect(buttons()[0].disabled).toBe(true);
  nextInput.value = "Second answer";
  nextInput.dispatchEvent(new Event("input"));
  await element.updateComplete;
  buttons()[0].click();
  expect(answers).toEqual([
    { id: 10, result: { answers: { name: { answers: ["First answer"] } } } },
    { id: 11, result: { answers: { name: { answers: ["Second answer"] } } } },
  ]);
});

it("shows the additional permissions a command approval would grant", async () => {
  const additionalPermissions = {
    network: { enabled: true },
    fileSystem: { read: null, write: ["/Users/someone/Documents"] },
  };
  const { element, answers, buttons } = await show({
    ...command,
    params: { ...command.params, additionalPermissions },
  });
  expect(element.textContent).toContain(JSON.stringify(additionalPermissions));
  buttons()[0].click();
  expect(answers).toEqual([{ id: 7, result: { decision: "accept" } }]);
});

it("asks about an MCP tool call as a question with its server's choices and arguments", async () => {
  const question = "Allow the docs MCP server to run tool \"search\"?\n\n{\"q\":\"notes\"}";
  const { element, answers, buttons } = await show({
    method: "item/tool/requestUserInput",
    id: 9,
    params: {
      threadId: "t", turnId: "turn", itemId: "call", isBlocking: true, autoResolutionMs: null,
      questions: [{
        id: "tool_call_approval_call", header: "Approve tool call?", question, isOther: false, isSecret: false,
        options: ["Allow", "Allow for this session", "Always allow", "Deny"].map((label) => ({ label, description: "" })),
      }],
    },
  });
  expect(element.querySelector(".approval__reason")?.textContent).toBe(question);
  expect(buttons().map((button) => button.textContent)).toEqual(["Allow", "Allow for this session", "Always allow", "Deny"]);
  buttons()[2].click();
  expect(answers).toEqual([{ id: 9, result: { answers: { tool_call_approval_call: { answers: ["Always allow"] } } } }]);
});

const work = (id: string, fields: Partial<Delegation> = {}): Delegation => ({
  id, executor: "codex", threadId: "t", instruction: "Fix the failing build", status: "waiting",
  lastMessage: null, lastError: null, waitingFor: [], holder: "agent", resumeObservationRequired: false,
  goal: null, waitingDraft: null, createdAt: 1, updatedAt: 1, ...fields,
});

const asks = (id: string, title: string, options: DelegationRequest["options"]): DelegationRequest => ({ id, title, options });

/// The panel showing background requests, with what it asks the page to send.
async function showBackground(background: BackgroundRequest[], request: ApprovalRequest | null = null) {
  const element = document.createElement("jt-approval") as JtApproval;
  element.request = request;
  element.background = background;
  element.pendingCount = background.length + (request ? 1 : 0);
  const responses: DelegationRespondParams[] = [];
  element.addEventListener(RESPOND_REQUEST, (event) => responses.push((event as CustomEvent<DelegationRespondParams>).detail));
  document.body.append(element);
  await element.updateComplete;
  const labels = () => [...element.querySelectorAll<HTMLButtonElement>("button")].map((button) => button.textContent);
  return { element, responses, labels };
}

it("the panel answers a background request", async () => {
  const delegation = work("dlg_1", { waitingFor: [asks("req_1", "Run cargo test", [
    { id: "1", name: "Allow", kind: "allowOnce" },
    { id: "2", name: "Reject", kind: "rejectOnce" },
  ])] });
  const later = work("dlg_2", { createdAt: 2, waitingFor: [asks("req_9", "Push to origin", [
    { id: "1", name: "Allow", kind: "allowOnce" },
  ])] });
  // The conversation's waiting work, the oldest first; other conversations' and running work stay out.
  const background = backgroundRequests([
    later, work("dlg_3", { threadId: "elsewhere", waitingFor: later.waitingFor }),
    work("dlg_4", { status: "running" }), delegation,
  ], "t");
  expect(background.map(({ delegation, request }) => [delegation.id, request.id])).toEqual([["dlg_1", "req_1"], ["dlg_2", "req_9"]]);

  // The backend's own request comes first.
  const { element, responses, labels } = await showBackground(background, command);
  expect(element.querySelector(".approval__title")?.textContent).toBe("Run this command?");
  expect(element.querySelector(".approval__queue")?.textContent).toBe("3 waiting");

  element.request = null;
  element.pendingCount = 2;
  await element.updateComplete;
  expect(element.querySelector(".approval__title")?.textContent).toBe("Run cargo test");
  expect(element.querySelector(".approval__meta")?.textContent).toBe("Codex · Fix the failing build");
  expect(element.querySelector(".approval__queue")?.textContent).toBe("2 waiting");
  expect(labels()).toEqual(["Allow", "Reject"]);

  element.querySelector<HTMLButtonElement>(".approval__action--allow")!.click();
  expect(responses).toEqual([{ id: "dlg_1", requestId: "req_1", optionId: "1" }]);

  // While the answer is sent, every button waits.
  element.answering = new Set([requestKey("dlg_1", "req_1")]);
  await element.updateComplete;
  expect([...element.querySelectorAll<HTMLButtonElement>("button")].every((button) => button.disabled)).toBe(true);
});

it("the panel shows a draft whole and answers it with its hash", async () => {
  const options: DelegationRequest["options"] = [
    { id: "1", name: "Approve once", kind: "allowOnce" },
    { id: "2", name: "Reject", kind: "rejectOnce" },
  ];
  const drafted = work("dlg_1", {
    waitingFor: [asks("req_1", "Send this message to Ana?", options)],
    waitingDraft: { requestId: "req_1", hash: "ab", kind: "message", target: "Ana in Messages", fields: [{ name: "body", value: "See you at 6." }], expiresAt: 1 },
  });
  const plain = work("dlg_2", { createdAt: 2, waitingFor: [asks("req_2", "Run cargo test", options)] });

  const { element, responses } = await showBackground(backgroundRequests([drafted, plain], "t"));
  const buttons = () => [...element.querySelectorAll<HTMLButtonElement>(".approval__action")];
  await vi.waitFor(() => expect(buttons().map((button) => button.textContent)).toEqual(["Approve", "Reject"]));
  expect(element.querySelector(".task-view__draft-value")?.textContent).toBe("See you at 6.");
  await vi.waitFor(() => expect(buttons()[1].disabled).toBe(false), 3000);
  buttons()[1].click();
  expect(responses).toEqual([{ id: "dlg_1", requestId: "req_1", optionId: "2", draftHash: "ab" }]);
});

it("only offered options become buttons", async () => {
  const once = work("dlg_1", { waitingFor: [asks("req_1", "Delete build/", [
    { id: "1", name: "Allow", kind: "allowOnce" },
    { id: "2", name: "Reject", kind: "rejectOnce" },
  ])] });
  const { element, labels } = await showBackground(backgroundRequests([once], "t"));
  expect(labels()).toEqual(["Allow", "Reject"]);
  expect(element.querySelectorAll(".approval__action--allow")).toHaveLength(1);

  element.background = backgroundRequests([work("dlg_1", { waitingFor: [asks("req_1", "Run cargo test", [
    { id: "1", name: "Allow", kind: "allowOnce" },
    { id: "2", name: "Always allow", kind: "allowAlways" },
    { id: "3", name: "Reject", kind: "rejectOnce" },
  ])] })], "t");
  await element.updateComplete;
  expect(labels()).toEqual(["Allow", "Always allow", "Reject"]);
});
