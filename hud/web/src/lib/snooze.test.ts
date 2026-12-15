import { expect, it } from "vitest";
import { snoozeChoices, snoozedText } from "./snooze";

const offered = (now: Date) => snoozeChoices(now).map(({ label, until }) => [label, snoozedText(until, now)]);

it("offers an hour, this evening and tomorrow morning", () => {
  expect(offered(new Date(2026, 11, 15, 9, 30))).toEqual([
    ["1 hour", "Snoozed until 10:30"],
    ["This evening", "Snoozed until 18:00"],
    ["Tomorrow morning", "Snoozed until tomorrow, 9:00"],
  ]);
});

it("leaves the evening out once it is less than an hour off, and crosses the month's end", () => {
  expect(offered(new Date(2026, 11, 31, 23, 30))).toEqual([
    ["1 hour", "Snoozed until tomorrow, 0:30"],
    ["Tomorrow morning", "Snoozed until tomorrow, 9:00"],
  ]);
  expect(snoozeChoices(new Date(2026, 11, 31, 23, 30))[1].until).toEqual(new Date(2027, 0, 1, 9));
});
