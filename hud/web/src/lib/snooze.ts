import { clockTime } from "./short-time.ts";

const HOUR = 60 * 60_000;
const EVENING = 18;
const MORNING = 9;

/// A time a reminder can be put off to.
export type SnoozeChoice = { label: string; until: Date };

/// When to be reminded again: in an hour, this evening while that is further off than an hour, and
/// tomorrow morning.
export function snoozeChoices(now: Date = new Date()): SnoozeChoice[] {
  const inAnHour = new Date(now.getTime() + HOUR);
  const at = (days: number, hour: number) => new Date(now.getFullYear(), now.getMonth(), now.getDate() + days, hour);
  const evening = at(0, EVENING);
  return [
    { label: "1 hour", until: inAnHour },
    ...(evening > inAnHour ? [{ label: "This evening", until: evening }] : []),
    { label: "Tomorrow morning", until: at(1, MORNING) },
  ];
}

/// What the mailbox says once an item is put off: until 18:00, or until tomorrow, 9:00.
export function snoozedText(until: Date, now: Date = new Date()): string {
  return `Snoozed until ${until.toDateString() === now.toDateString() ? "" : "tomorrow, "}${clockTime(until)}`;
}
