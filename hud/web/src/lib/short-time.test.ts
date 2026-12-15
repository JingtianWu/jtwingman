import { expect, it } from "vitest";
import { shortTime, shortUpcoming } from "./short-time";

const at = (year: number, month: number, day: number, hour = 12, minute = 0) =>
  new Date(year, month, day, hour, minute).getTime() / 1000;
const now = new Date(2026, 11, 15, 9, 30);

it("says when something happened in a few characters", () => {
  expect(shortTime(now.getTime() / 1000 - 20, now)).toBe("Now");
  expect(shortTime(at(2026, 11, 15, 0, 5), now)).toBe("0:05");
  // Yesterday is the calendar's, not the last 24 hours.
  expect(shortTime(at(2026, 11, 14, 23, 59), now)).toBe("Yesterday");
  expect(shortTime(at(2026, 11, 12), now)).toBe("Sat");
  expect(shortTime(at(2026, 11, 1), now)).toBe("Dec 1");
  expect(shortTime(at(2025, 11, 1), now)).toBe("Dec 1, 2025");
});

it("says when something will happen", () => {
  expect(shortUpcoming(at(2026, 11, 15, 15, 5), now)).toBe("15:05");
  expect(shortUpcoming(at(2026, 11, 16, 8), now)).toBe("Tomorrow");
  expect(shortUpcoming(at(2026, 11, 18), now)).toBe("Fri");
  expect(shortUpcoming(at(2027, 0, 3), now)).toBe("Jan 3");
});
