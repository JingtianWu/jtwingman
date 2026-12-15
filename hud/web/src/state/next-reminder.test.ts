import { afterEach, expect, it, vi } from "vitest";
import type { ScheduledJob } from "../protocol/v2/ScheduledJob";
import type { ServerNotification } from "../protocol/ServerNotification";
import { NextReminder } from "./next-reminder";

afterEach(() => vi.useRealTimers());

const job = (name: string, fields: Partial<ScheduledJob> = {}): ScheduledJob => ({
  id: name, name, enabled: true, kind: "reminder", timing: { type: "at", at: 10 }, nextRunAt: 10, lastRunAt: null,
  lastStatus: null, lastError: null, createdAt: 1, updatedAt: 1, ...fields,
});

it("finds the soonest reminder still to come, past other schedules and pages", async () => {
  const pages = [
    { data: [job("Heartbeat", { kind: "watch" }), job("Off", { enabled: false })], nextCursor: "2" },
    { data: [job("Dentist"), job("Expenses", { nextRunAt: 20 })], nextCursor: null },
  ];
  const reminder = new NextReminder(async ({ cursor }) => pages[cursor ? 1 : 0], () => {});
  expect(reminder.next).toBeUndefined();
  await reminder.load();
  expect(reminder.next?.name).toBe("Dentist");
});

it("tells no reminder from one that cannot be read", async () => {
  let data: ScheduledJob[] | null = [job("Given", { nextRunAt: null })];
  const reminder = new NextReminder(async () => {
    if (!data) throw new Error("unknown method");
    return { data, nextCursor: null };
  }, () => {});
  await reminder.load();
  expect(reminder.next).toBeNull();
  data = null;
  await reminder.load();
  expect(reminder.next).toBeUndefined();
});

it("reads again once after JT may have set or given one", async () => {
  vi.useFakeTimers();
  const list = vi.fn(async () => ({ data: [], nextCursor: null }));
  const reminder = new NextReminder(list, () => {});
  const replyDone = { method: "thread/voice/event", params: { type: "replyDone" } } as unknown as ServerNotification;
  reminder.apply(replyDone);
  reminder.apply(replyDone);
  reminder.apply({ method: "pause/changed", params: { pause: null } });
  await vi.runAllTimersAsync();
  expect(list).toHaveBeenCalledTimes(1);
});
