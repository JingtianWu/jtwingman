import { afterEach, expect, it, vi } from "vitest";
import { PRESENTATION_CHANGED } from "../menus/menu-surface";
import "./jt-mailbox";
import {
  CLOSE_MAILBOX, OPEN_NOTICE, READ_NOTICES, REMOVE_NOTICES, SNOOZE_NOTICE, UNDO_REMOVE, type JtMailbox, type SnoozeRequest,
} from "./jt-mailbox";
import { OPEN_TASK } from "./ongoing-tasks";
import { requestKey, RESPOND_REQUEST } from "./jt-approval";
import type { Delegation } from "../protocol/v2/Delegation";
import type { DelegationRespondParams } from "../protocol/v2/DelegationRespondParams";
import type { Notice } from "../protocol/v2/Notice";

afterEach(() => document.body.replaceChildren());

const notice = (id: string, fields: Partial<Notice> = {}): Notice => ({
  id, kind: "finished", title: `news ${id}`, body: "", threadId: "t1", delegationId: "dlg_1", scheduleId: null,
  requestId: null, read: false, delivery: "unheard", resolved: false, occurrences: 1, createdAt: 1, updatedAt: 1,
  ...fields,
});

const waiting = (fields: Partial<Delegation> = {}): Delegation => ({
  id: "dlg_1", executor: "codex", threadId: "t1", instruction: "Fix the failing build", status: "waiting",
  lastMessage: null, lastError: null, holder: "agent", resumeObservationRequired: false, goal: null,
  waitingDraft: null, createdAt: 1, updatedAt: 1,
  waitingFor: [
    { id: "req_1", title: "Run cargo test", options: [
      { id: "1", name: "Allow", kind: "allowOnce" },
      { id: "2", name: "Reject", kind: "rejectOnce" },
    ] },
    { id: "req_2", title: "Push to origin", options: [
      { id: "1", name: "Allow", kind: "allowOnce" },
      { id: "2", name: "Always allow", kind: "allowAlways" },
    ] },
  ],
  ...fields,
});

/// The mailbox showing `notices`, with what it asks the page to do.
async function show(notices: Notice[], delegations: Delegation[] = []) {
  const element = document.createElement("jt-mailbox") as JtMailbox;
  element.notices = notices;
  element.delegations = new Map(delegations.map((delegation) => [delegation.id, delegation]));
  const asked: [string, unknown][] = [];
  for (const name of [OPEN_NOTICE, READ_NOTICES, REMOVE_NOTICES, UNDO_REMOVE, CLOSE_MAILBOX, OPEN_TASK]) {
    element.addEventListener(name, (event) => asked.push([name, (event as CustomEvent).detail]));
  }
  const responses: DelegationRespondParams[] = [];
  element.addEventListener(RESPOND_REQUEST, (event) => responses.push((event as CustomEvent<DelegationRespondParams>).detail));
  document.body.append(element);
  await element.updateComplete;
  const titles = () => [...element.querySelectorAll(".notice__title")].map((title) => title.textContent);
  const row = (title: string) =>
    [...element.querySelectorAll<HTMLElement>(".notice")].find((item) => item.querySelector(".notice__title")?.textContent === title)!;
  const removal = (title: string) => row(title).querySelector<HTMLButtonElement>(".notice__remove");
  const answers = (title: string) => [...row(title).querySelectorAll<HTMLButtonElement>(".approval__action")];
  const press = async (label: string) => {
    [...element.querySelectorAll("button")].find((button) => button.textContent?.trim() === label)!.click();
    await element.updateComplete;
  };
  return { element, asked, responses, titles, row, removal, answers, press };
}

const draft = {
  requestId: "req_1", hash: "ab", kind: "message", target: "Ana in Messages", expiresAt: 1,
  fields: [{ name: "Subject", value: "Dinner" }, { name: "Body", value: "See you at 6.\nBring the keys." }],
};

it("a click opens an item in place and reads it; its conversation and task have buttons of their own", async () => {
  const { element, asked, row, press } = await show([
    notice("new", { title: "Tests failed", kind: "failed", body: "Two of them." }),
    notice("old", { title: "Build fixed", read: true, delegationId: null, threadId: null }),
  ], [waiting({ status: "failed", waitingFor: [] })]);

  row("Tests failed").click();
  await element.updateComplete;
  expect(asked).toEqual([[READ_NOTICES, ["new"]]]);
  expect(row("Tests failed").querySelector(".notice__open")?.getAttribute("aria-expanded")).toBe("true");
  await press("Open task");
  await press("Open conversation");
  expect(asked.slice(1)).toEqual([[OPEN_TASK, "dlg_1"], [OPEN_NOTICE, "new"], [CLOSE_MAILBOX, null]]);

  // One open at a time; a read item is not read again, and one that leads nowhere offers nothing.
  row("Build fixed").querySelector<HTMLButtonElement>(".notice__open")!.click();
  await element.updateComplete;
  expect(row("Tests failed").classList.contains("notice--open")).toBe(false);
  expect(row("Build fixed").querySelector(".notice__links")).toBeNull();
  expect(asked).toHaveLength(4);
});

it("filters by what needs the user and by reminders", async () => {
  const { titles, press, element } = await show([
    notice("1", { title: "Allow the install?", kind: "waiting" }),
    notice("2", { title: "Answered", kind: "waiting", resolved: true }),
    notice("3", { title: "Sign in again", kind: "attention" }),
    notice("4", { title: "Call the dentist", kind: "reminder" }),
    notice("5", { title: "Build fixed" }),
  ]);
  expect(titles()).toHaveLength(5);
  await press("Needs you");
  expect(titles()).toEqual(["Allow the install?", "Sign in again"]);
  await press("Reminders");
  expect(titles()).toEqual(["Call the dentist"]);

  element.notices = [];
  await element.updateComplete;
  expect(element.querySelector(".mailbox__empty")?.textContent).toBe("No reminders");
});

it("removes one item or clears what the filter lists, never what still waits, and offers Undo while it can", async () => {
  const { element, asked, removal, press } = await show([
    notice("asks", { title: "Allow the install?", kind: "waiting" }),
    notice("answered", { title: "Push to origin?", kind: "waiting", resolved: true }),
    notice("dentist", { title: "Call the dentist", kind: "reminder" }),
    notice("done", { title: "Build fixed" }),
  ]);
  expect(removal("Allow the install?")).toBeNull();
  expect(removal("Call the dentist")?.title).toBe("Done");
  removal("Build fixed")!.click();
  await press("Clear all");
  await press("Reminders");
  await press("Clear all");
  expect(asked).toEqual([
    [REMOVE_NOTICES, ["done"]],
    [REMOVE_NOTICES, ["answered", "dentist", "done"]],
    [REMOVE_NOTICES, ["dentist"]],
  ]);
  expect(element.querySelector(".mailbox__undo")).toBeNull();

  element.undoable = true;
  await element.updateComplete;
  await press("Undo");
  expect(asked.at(-1)).toEqual([UNDO_REMOVE, null]);

  await press("Needs you");
  expect(element.querySelector<HTMLButtonElement>(".mailbox__clear")!.disabled).toBe(true);
});

it("marks every unread item read, whatever the filter", async () => {
  const { asked, press } = await show([
    notice("1", { kind: "reminder" }), notice("2"), notice("3", { read: true }),
  ]);
  await press("Reminders");
  await press("Mark all read");
  expect(asked).toEqual([[READ_NOTICES, ["1", "2"]]]);
});

it("a waiting row answers with its request's options", async () => {
  const { element, responses, answers } = await show([
    notice("asks", { title: "Push to origin?", kind: "waiting", requestId: "req_2" }),
    notice("other", { title: "Run cargo test?", kind: "waiting", requestId: "req_1" }),
    notice("answered", { title: "Delete build/?", kind: "waiting", requestId: "req_0", resolved: true }),
    notice("done", { title: "Build fixed" }),
  ], [waiting()]);

  // Each row offers the options of the request it names, in their order, and only those.
  expect(answers("Push to origin?").map((button) => button.textContent)).toEqual(["Allow", "Always allow"]);
  expect(answers("Run cargo test?").map((button) => button.textContent)).toEqual(["Allow", "Reject"]);
  expect(answers("Delete build/?")).toEqual([]);
  expect(answers("Build fixed")).toEqual([]);

  answers("Push to origin?")[1].click();
  expect(responses).toEqual([{ id: "dlg_1", requestId: "req_2", optionId: "2" }]);

  // While the answer is sent, that request's buttons wait.
  element.answering = new Set([requestKey("dlg_1", "req_2")]);
  await element.updateComplete;
  expect(answers("Push to origin?").every((button) => button.disabled)).toBe(true);
  expect(answers("Run cargo test?").some((button) => button.disabled)).toBe(false);

  // Once the work no longer waits on it, the row offers nothing to answer.
  element.delegations = new Map([["dlg_1", waiting({ status: "running", waitingFor: [] })]]);
  await element.updateComplete;
  expect(answers("Push to origin?")).toEqual([]);
});

it("a row of work on a draft offers its review, and Approve and Reject only under the whole draft", async () => {
  const { responses, answers, row, press } = await show([
    notice("asks", { title: "Send this message to Ana?", kind: "waiting", requestId: "req_1" }),
  ], [waiting({ waitingDraft: draft })]);

  expect(answers("Send this message to Ana?").map((button) => button.textContent)).toEqual(["Review draft"]);
  await press("Review draft");
  const shown = row("Send this message to Ana?");
  expect([...shown.querySelectorAll(".task-view__draft-value")].map((value) => value.textContent))
    .toEqual(["Dinner", "See you at 6.\nBring the keys."]);
  expect(shown.querySelector(".task-view__draft-target")?.textContent).toContain("Ana in Messages");
  const buttons = () => answers("Send this message to Ana?");
  await vi.waitFor(() => expect(buttons().map((button) => [button.textContent, button.disabled]))
    .toEqual([["Approve", false], ["Reject", false]]), 3000);
  buttons()[0].click();
  expect(responses).toEqual([{ id: "dlg_1", requestId: "req_1", optionId: "1", draftHash: "ab" }]);

  // Closed again, the row has no answer of its own.
  row("Send this message to Ana?").querySelector<HTMLButtonElement>(".notice__open")!.click();
  await vi.waitFor(() => expect(buttons().map((button) => button.textContent)).toEqual(["Review draft"]));
});

it("closes on Escape, on a click elsewhere in the HUD and as the HUD collapses", async () => {
  const { element, asked } = await show([notice("1")]);
  const elsewhere = document.createElement("button");
  document.body.append(elsewhere);
  element.querySelector(".mailbox")!.dispatchEvent(new Event("pointerdown", { bubbles: true }));
  expect(asked).toEqual([]);
  elsewhere.dispatchEvent(new Event("pointerdown", { bubbles: true }));
  document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" }));
  document.dispatchEvent(new CustomEvent(PRESENTATION_CHANGED, { detail: { panelsOpen: true } }));
  document.dispatchEvent(new CustomEvent(PRESENTATION_CHANGED, { detail: { panelsOpen: false } }));
  expect(asked.map(([name]) => name)).toEqual([CLOSE_MAILBOX, CLOSE_MAILBOX, CLOSE_MAILBOX]);
});

it("opens on the item a notification names", async () => {
  const { element, row } = await show([notice("1", { title: "Build fixed" }), notice("2", { title: "Call the dentist", kind: "reminder" })]);
  element.shown = "2";
  await element.updateComplete;
  expect(row("Call the dentist").classList.contains("notice--open")).toBe(true);
  expect(row("Build fixed").classList.contains("notice--open")).toBe(false);
});

it("a reminder, and nothing else, can be put off to one of the times offered", async () => {
  const { element, row } = await show([
    notice("dentist", { title: "Call the dentist", kind: "reminder" }),
    notice("done", { title: "Build fixed" }),
    notice("asks", { title: "Allow the install?", kind: "waiting" }),
  ]);
  const requests: SnoozeRequest[] = [];
  element.addEventListener(SNOOZE_NOTICE, (event) => requests.push((event as CustomEvent<SnoozeRequest>).detail));
  expect(element.querySelectorAll(".notice__snooze")).toHaveLength(1);

  row("Call the dentist").querySelector<HTMLButtonElement>(".notice__snooze")!.click();
  await element.updateComplete;
  const menu = element.querySelector("jt-menu") as HTMLElement & { updateComplete: Promise<boolean> };
  await menu.updateComplete;
  const before = Date.now();
  menu.querySelector<HTMLButtonElement>("[role=menuitem]")!.click();
  expect(requests.map(({ id }) => id)).toEqual(["dentist"]);
  expect(Math.abs(requests[0].until.getTime() - before - 60 * 60_000)).toBeLessThan(5_000);
  await element.updateComplete;
  expect(element.querySelector("jt-menu")).toBeNull();
  // Choosing a time is not opening the item.
  expect(row("Call the dentist").classList.contains("notice--open")).toBe(false);
});

it("lists the reminders still to come under Reminders, with their time", async () => {
  const { element, titles, press } = await show([notice("a")]);
  const tomorrow = new Date();
  tomorrow.setDate(tomorrow.getDate() + 1);
  tomorrow.setHours(9, 0, 0, 0);
  element.coming = [{ id: "s1", name: "Get up", nextRunAt: tomorrow.getTime() / 1000 }];
  await element.updateComplete;
  expect(titles()).toEqual(["news a"]);
  await press("Reminders");
  expect(titles()).toEqual(["Get up"]);
  expect(element.querySelector(".notice__body")?.textContent).toBe("Tomorrow at 9:00");
});
