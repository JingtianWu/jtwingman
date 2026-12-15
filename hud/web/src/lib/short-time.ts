const MINUTE = 60_000;
const DAY = 24 * 60 * MINUTE;

const startOfDay = (time: Date): number => new Date(time.getFullYear(), time.getMonth(), time.getDate()).getTime();

/// The time of day as the HUD's clock shows it: 9:05, 15:30.
export function clockTime(time: Date): string {
  return `${time.getHours()}:${String(time.getMinutes()).padStart(2, "0")}`;
}

/// When something happened, in the few characters a row has for it: Now, 9:12, Yesterday, Mon, Dec 3.
/// `seconds` is Unix time.
export function shortTime(seconds: number, now: Date = new Date()): string {
  const time = new Date(seconds * 1000);
  const age = now.getTime() - time.getTime();
  if (Math.abs(age) < MINUTE) return "Now";
  // Rounded, so a day of 23 or 25 hours still counts as one.
  const days = Math.round((startOfDay(now) - startOfDay(time)) / DAY);
  if (days === 0) return clockTime(time);
  if (days === 1) return "Yesterday";
  if (days > 1 && days < 7) return time.toLocaleDateString("en-US", { weekday: "short" });
  return time.toLocaleDateString("en-US", {
    month: "short",
    day: "numeric",
    ...(time.getFullYear() === now.getFullYear() ? {} : { year: "numeric" }),
  });
}

/// When something will happen, as short: 9:00 today, Tomorrow, Fri, Jan 3.
export function shortUpcoming(seconds: number, now: Date = new Date()): string {
  const time = new Date(seconds * 1000);
  const days = Math.round((startOfDay(time) - startOfDay(now)) / DAY);
  if (days <= 0) return clockTime(time);
  if (days === 1) return "Tomorrow";
  return days < 7
    ? time.toLocaleDateString("en-US", { weekday: "short" })
    : time.toLocaleDateString("en-US", { month: "short", day: "numeric" });
}
