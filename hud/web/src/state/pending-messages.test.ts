import { expect, it, vi } from "vitest";
import { PendingMessages } from "./pending-messages.ts";

function store() {
  const changed = vi.fn();
  const messages = new PendingMessages(changed);
  const add = (clientId: string, threadId = "A") =>
    messages.add({ clientId, threadId, text: clientId, attachments: [], time: 0 });
  const states = (threadId = "A") => messages.forThread(threadId).map((message) => [message.clientId, message.state]);
  return { messages, changed, add, states };
}

it("marks a message whose voice session ended before its record as not sent", () => {
  const { messages, add, states } = store();
  add("recorded");
  add("lost");
  messages.accepted("recorded");
  messages.accepted("lost");
  messages.recorded("recorded");

  messages.sessionEnded("A");

  expect(states()).toEqual([
    ["recorded", "recorded"],
    ["lost", "notSent"],
  ]);
  expect(messages.sending("A")).toBe(false);
});

it("marks a message taken after its session ended as not sent too", () => {
  const { messages, add, states } = store();
  add("late");
  messages.sessionEnded("A");
  expect(states()).toEqual([["late", "sending"]]);

  messages.accepted("late");

  expect(states()).toEqual([["late", "notSent"]]);
});

it("leaves other conversations' messages alone when a session ends", () => {
  const { messages, add, states } = store();
  add("other", "B");
  messages.accepted("other");
  messages.sessionEnded("A");
  expect(states("B")).toEqual([["other", "sending"]]);
  expect(messages.sending("B")).toBe(true);
});

it("sends a message that was not sent again under a new id", () => {
  const { messages, add, states } = store();
  add("first");
  messages.accepted("first");
  messages.sessionEnded("A");

  const retried = messages.retry("first", "second");

  expect(retried).toMatchObject({ clientId: "second", text: "first", state: "sending", accepted: false });
  expect(states()).toEqual([["second", "sending"]]);
  expect(messages.retry("second", "third")).toBeNull();
});

it("keeps a refused retry as not sent, and drops a refused first send", () => {
  const { messages, add, states } = store();
  add("first");
  messages.refused("first");
  expect(states()).toEqual([]);

  add("again");
  messages.accepted("again");
  messages.sessionEnded("A");
  messages.retry("again", "retry");
  messages.refused("retry");
  expect(states()).toEqual([["retry", "notSent"]]);
});

it("lets a message go once the chat shows its record", () => {
  const { messages, add, states, changed } = store();
  add("one");
  add("two");
  changed.mockClear();

  messages.shown(new Set(["one", "elsewhere"]));

  expect(states()).toEqual([["two", "sending"]]);
  expect(changed).toHaveBeenCalledTimes(1);
  messages.shown(new Set(["one"]));
  expect(changed).toHaveBeenCalledTimes(1);
});
