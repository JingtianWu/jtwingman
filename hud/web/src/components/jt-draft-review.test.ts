import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { Delegation } from "../protocol/v2/Delegation";
import type { DelegationRequestOption } from "../protocol/v2/DelegationRequestOption";
import "./jt-draft-review";
import type { JtDraftReview } from "./jt-draft-review";

beforeEach(() => void vi.useFakeTimers());
afterEach(() => { document.body.replaceChildren(); vi.useRealTimers(); });

const OPTIONS: DelegationRequestOption[] = [
  { id: "1", name: "Approve once", kind: "allowOnce" },
  { id: "2", name: "Reject", kind: "rejectOnce" },
];

/// Work waiting on the draft `body` asks to approve, as request `requestId`.
const drafting = (requestId: string, body: string, options = OPTIONS): Delegation => ({
  id: "dlg_1", executor: "computer_use", threadId: "t1", instruction: "Write to Ana", status: "waiting",
  lastMessage: null, lastError: null, holder: "agent", resumeObservationRequired: false, goal: null,
  createdAt: 1, updatedAt: 1, waitingFor: [{ id: requestId, title: "Send this?", options }],
  waitingDraft: { requestId, hash: `hash of ${body}`, kind: "message", target: "Ana", expiresAt: 1, fields: [{ name: "body", value: body }] },
});

async function show(delegation: Delegation) {
  const element = document.createElement("jt-draft-review") as JtDraftReview;
  const answers: string[][] = [];
  element.delegation = delegation;
  element.answer = (...answer) => answers.push(answer);
  document.body.append(element);
  await element.updateComplete;
  const button = (label: string) =>
    [...element.querySelectorAll("button")].find((candidate) => candidate.textContent === label)!;
  const settle = async () => {
    vi.advanceTimersByTime(1000);
    await element.updateComplete;
  };
  return { element, answers, button, settle };
}

const click = (button: HTMLButtonElement, detail: number) =>
  button.dispatchEvent(new MouseEvent("click", { bubbles: true, detail }));

it("answers with the draft on screen, once for a double click", async () => {
  const { element, answers, button, settle } = await show(drafting("req_1", "See you at 6."));
  await settle();
  click(button("Approve"), 1);
  click(button("Approve"), 2);
  expect(answers).toEqual([["1", "hash of See you at 6."]]);
  // While that answer is sent, neither button gives another.
  element.busy = true;
  await element.updateComplete;
  button("Reject").click();
  expect(answers).toHaveLength(1);
});

it("a click meant for one draft does not answer the next one to appear under it", async () => {
  const { element, answers, button, settle } = await show(drafting("req_1", "See you at 6."));
  await settle();
  click(button("Approve"), 1);
  element.delegation = drafting("req_2", "Delete everything.");
  await element.updateComplete;
  // Slower than a double click: a new click, at the same place, as the new draft appears.
  click(button("Approve"), 1);
  expect(answers).toEqual([["1", "hash of See you at 6."]]);
  await settle();
  click(button("Reject"), 1);
  expect(answers.at(-1)).toEqual(["2", "hash of Delete everything."]);
});

it("never offers to approve more than this draft", async () => {
  const { element } = await show(drafting("req_1", "See you at 6.", [
    OPTIONS[0], { id: "3", name: "Approve for this task", kind: "allowAlways" }, OPTIONS[1],
  ]));
  expect([...element.querySelectorAll("button")].map((button) => button.textContent)).toEqual(["Approve", "Reject"]);
});
