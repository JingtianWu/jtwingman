import { afterEach, expect, it, vi } from "vitest";
import "../components/jt-left-panel";
import type { JtLeftPanel } from "../components/jt-left-panel";
import "../components/jt-right-panel";
import type { JtRightPanel } from "../components/jt-right-panel";
import type { Pause } from "../protocol/v2/Pause";
import type { PauseSetParams } from "../protocol/v2/PauseSetParams";
import { PAUSE_EVERYTHING, PauseSwitch, pausedSince } from "./pause";

afterEach(() => { document.body.replaceChildren(); vi.unstubAllGlobals(); vi.useRealTimers(); });

// 2026-10-27 13:05 in the test's zone; the tests run later that day.
const PAUSED_AT = new Date(2026, 9, 27, 13, 5).getTime() / 1000;
const TIME_OF_DAY = new Date(PAUSED_AT * 1000).toLocaleString([], { hour: "numeric", minute: "2-digit" });
const paused: Pause = { reason: null, pausedAt: PAUSED_AT, pausedWork: ["dlg_1"] };

/// The panel showing the switch, which a click on its control toggles, as the page wires it.
function setup(read: Pause | null) {
  vi.useFakeTimers({ toFake: ["Date"] });
  vi.setSystemTime(new Date(2026, 9, 27, 15, 30));
  // The chat beside Ongoing tasks scrolls on frames, which jsdom cannot.
  vi.stubGlobal("requestAnimationFrame", () => 0);
  vi.stubGlobal("cancelAnimationFrame", () => {});
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  const set = vi.fn(async ({ paused }: PauseSetParams) => ({
    pause: paused ? { reason: null, pausedAt: PAUSED_AT + 60, pausedWork: [] } : null,
    notPaused: [],
  }));
  const right = document.createElement("jt-right-panel") as JtRightPanel;
  // Ongoing tasks, with its control, is there while something runs.
  right.tasks = [{
    id: "1", executor: "codex", threadId: null, instruction: "Fix the build", status: "running", lastMessage: null,
    lastError: null, waitingFor: [], waitingDraft: null, holder: "agent", resumeObservationRequired: false, goal: null,
    createdAt: 1, updatedAt: 1,
  }];
  document.body.append(right);
  const pause = new PauseSwitch(async () => ({ pause: read }), set, () => {
    right.pause = pause.pause;
    right.pauseSetting = pause.setting;
  });
  right.addEventListener(PAUSE_EVERYTHING, (event) => void pause.toggle((event as CustomEvent<boolean>).detail));
  const control = () => right.querySelector<HTMLButtonElement>(".tasks__pause")!;
  const line = () => right.querySelector(".tasks__paused")?.textContent?.trim() ?? null;
  return { right, pause, set, control, line };
}

it("shows paused with its time and sends resume", async () => {
  const { right, pause, set, control, line } = setup(paused);
  await pause.load();
  await right.updateComplete;

  expect(control().textContent?.trim()).toBe("Resume everything");
  expect(line()).toBe(`Paused since ${TIME_OF_DAY}`);

  control().click();
  await vi.waitFor(() => expect(control().textContent?.trim()).toBe("Pause everything"));
  expect(set.mock.calls).toEqual([[{ paused: false }]]);
  expect(line()).toBeNull();
});

it("pauses everything, and a pause made elsewhere shows as it is heard", async () => {
  const { right, pause, set, control, line } = setup(null);
  await pause.load();
  await right.updateComplete;
  expect(control().textContent?.trim()).toBe("Pause everything");
  expect(line()).toBeNull();

  control().click();
  await vi.waitFor(() => expect(control().textContent?.trim()).toBe("Resume everything"));
  expect(set.mock.calls).toEqual([[{ paused: true }]]);

  // Resumed by voice: every client hears it.
  pause.apply({ method: "pause/changed", params: { pause: null } });
  await right.updateComplete;
  expect(control().textContent?.trim()).toBe("Pause everything");
  // Paused again from another client.
  pause.apply({ method: "pause/changed", params: { pause: paused } });
  await right.updateComplete;
  expect(control().textContent?.trim()).toBe("Resume everything");
  expect(line()).toBe(`Paused since ${TIME_OF_DAY}`);
});

it("says the day when the pause began on another day, and only that it is paused when its time is unknown", () => {
  const now = new Date(2026, 9, 28, 9, 0);
  expect(pausedSince(paused, now)).toBe(`Paused since ${new Date(PAUSED_AT * 1000).toLocaleString([], {
    month: "short", day: "numeric", hour: "numeric", minute: "2-digit",
  })}`);
  expect(pausedSince({ ...paused, pausedAt: null }, now)).toBe("Paused");
});

it("keeps a change heard while the state was being read", async () => {
  let answer!: (value: { pause: Pause | null }) => void;
  const changed = vi.fn();
  const pause = new PauseSwitch(() => new Promise((resolve) => { answer = resolve; }), vi.fn(), changed);
  const loading = pause.load();
  pause.apply({ method: "pause/changed", params: { pause: paused } });
  answer({ pause: null });
  await loading;
  expect(pause.pause).toEqual(paused);
});

it("with nothing running, Ongoing tasks says so and offers its control only while everything is paused", async () => {
  const { right, pause, control, line } = setup(null);
  right.tasks = [];
  await pause.load();
  await right.updateComplete;
  const empty = () => right.querySelector(".tasks .tasks__empty")?.textContent;
  expect([empty(), control()]).toEqual(["No ongoing tasks", null]);

  pause.apply({ method: "pause/changed", params: { pause: paused } });
  await right.updateComplete;
  expect([empty(), line()]).toEqual(["No ongoing tasks", `Paused since ${TIME_OF_DAY}`]);
  expect(control().textContent?.trim()).toBe("Resume everything");
});

it("pauses and resumes from the Settings menu, where it is while nothing runs", async () => {
  const left = document.createElement("jt-left-panel") as JtLeftPanel;
  left.list = { pinned: [], recents: [], hasMoreRecents: false, loadingRecents: false, search: null, showArchived: false,
    sort: { pinned: "recency", recents: "recency" }, activeId: null, error: null };
  const asked: boolean[] = [];
  left.addEventListener(PAUSE_EVERYTHING, (event) => asked.push((event as CustomEvent<boolean>).detail));
  document.body.append(left);
  const choose = async (label: string) => {
    await left.updateComplete;
    left.querySelector<HTMLButtonElement>(".sidebar-footer-bar__settings")!.click();
    await left.updateComplete;
    await (left.querySelector("jt-menu") as HTMLElement & { updateComplete: Promise<boolean> }).updateComplete;
    [...left.querySelectorAll<HTMLButtonElement>("[role=menuitem]")].find((item) => item.textContent?.trim() === label)!.click();
  };
  await choose("Pause everything");
  left.pause = paused;
  await choose("Resume everything");
  expect(asked).toEqual([true, false]);
});
