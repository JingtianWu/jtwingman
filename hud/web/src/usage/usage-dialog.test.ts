import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { Client } from "../client";
import type { UsageReportResponse } from "../protocol/v2/UsageReportResponse";
import type { UsageTokens } from "../protocol/v2/UsageTokens";
import { showUsageDialog } from "./usage-dialog";

beforeEach(() => {
  vi.stubGlobal("requestAnimationFrame", (callback: FrameRequestCallback) => setTimeout(() => callback(0), 0));
  HTMLDialogElement.prototype.showModal = function () {
    this.open = true;
  };
  HTMLDialogElement.prototype.close = function () {
    this.open = false;
  };
  Element.prototype.getAnimations = () => [];
});

afterEach(async () => {
  document.body.replaceChildren();
  await new Promise((resolve) => setTimeout(resolve, 0));
  vi.unstubAllGlobals();
  Reflect.deleteProperty(HTMLDialogElement.prototype, "showModal");
  Reflect.deleteProperty(HTMLDialogElement.prototype, "close");
  Reflect.deleteProperty(Element.prototype, "getAnimations");
});

function tokens(input: number, output: number): UsageTokens {
  return { input, cacheRead: 0, cacheWrite: 0, output, reasoning: 0, total: input + output };
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (error: Error) => void;
  const promise = new Promise<T>((yes, no) => { resolve = yes; reject = no; });
  return { promise, resolve, reject };
}

// 2026-10-20 15:00 and 2026-10-22 09:30 local time, in Unix seconds.
const FIRST = new Date(2026, 9, 20, 15, 0).getTime() / 1000;
const LAST = new Date(2026, 9, 22, 9, 30).getTime() / 1000;

/// Three runs: one priced, one on a ChatGPT sign-in (included), one on an unpriced model.
function report(days = 30): UsageReportResponse {
  return {
    days,
    source: null,
    generatedAt: LAST + 60,
    overview: {
      runs: 3, apiCalls: 12, toolCalls: 20, tokens: { ...tokens(150_000, 9_000), cacheRead: 40_000, total: 199_000 },
      averageTokensPerRun: 66_333.3, estimatedCostNanos: 1_234_000_000, estimatedCostLabel: "~$1.23",
      includedCostRuns: 1, subscriptionCostRuns: 0, unknownCostRuns: 1, modelsWithPricing: ["gpt-6", "gpt-5.6"], modelsWithoutPricing: ["qwen3.8-max"],
      activeSeconds: 5400, activeTimeLabel: "1h 30m", averageRunSeconds: 1800, averageRunLabel: "30m",
      firstUsedAt: FIRST, lastUsedAt: LAST,
    },
    models: [
      { model: "gpt-6", runs: 1, apiCalls: 6, toolCalls: 12, tokens: tokens(100_000, 5_000), costNanos: 1_234_000_000,
        costLabel: "~$1.23", costStatus: "estimated", hasPricing: true },
      { model: "qwen3.8-max", runs: 1, apiCalls: 4, toolCalls: 6, tokens: tokens(40_000, 3_000), costNanos: 0,
        costLabel: "$0.00", costStatus: "unknown", hasPricing: false },
      { model: "gpt-5.6", runs: 1, apiCalls: 2, toolCalls: 2, tokens: tokens(10_000, 1_000), costNanos: 0,
        costLabel: "$0.00", costStatus: "included", hasPricing: true },
    ],
    sources: [
      { source: "conversation", runs: 2, apiCalls: 8, toolCalls: 14, tokens: tokens(110_000, 6_000) },
      { source: "voice", runs: 1, apiCalls: 2, toolCalls: 2, tokens: tokens(10_000, 1_000) },
      { source: "scheduledRun", runs: 1, apiCalls: 2, toolCalls: 4, tokens: tokens(30_000, 2_000) },
    ],
    // Seventeen tools: fifteen are listed and the rest counted.
    tools: Array.from({ length: 17 }, (_, index) => ({
      name: index === 0 ? "shell" : `tool_${index}`, count: index === 0 ? 4 : 1, percentage: index === 0 ? 20 : 5,
    })),
    activity: {
      byWeekday: [0, 1, 0, 0, 0, 0, 2],
      byHour: Array.from({ length: 24 }, (_, hour) => (hour === 15 ? 2 : hour === 9 ? 1 : 0)),
      busiestWeekday: "sunday", busiestHour: 15, activeDays: 2, bestStreak: 2,
    },
    notable: [
      { kind: "longestRun", run: { kind: "conversation", id: "thread-1", name: "Trip planning" }, value: 3600,
        valueLabel: "1h", startedAt: FIRST },
      { kind: "mostTokens", run: { kind: "task", id: "delegation-7", name: null }, value: 105_000,
        valueLabel: "105,000 tokens", startedAt: LAST },
    ],
  };
}

function open(answer: (params: { days?: number | null }) => UsageReportResponse | Promise<UsageReportResponse> = (params) => report(params.days ?? 30)) {
  const calls: Array<[string, unknown]> = [];
  const request = vi.fn(async (method: string, params: { days?: number | null }) => {
    calls.push([method, params]);
    return answer(params);
  });
  const closed = showUsageDialog({ client: { request } as unknown as Pick<Client, "request"> });
  return { calls, closed };
}

const dialog = () => document.querySelector<HTMLDialogElement>("dialog.jt-modal--usage")!;
const text = () => dialog().textContent?.replace(/\s+/g, " ") ?? "";
const button = (label: string) =>
  [...dialog().querySelectorAll<HTMLButtonElement>("button")].find(
    (element) => element.textContent?.trim() === label || element.getAttribute("aria-label") === label,
  )!;
const section = (title: string) => dialog().querySelector<HTMLElement>(`section[aria-label="${title}"]`);
const sectionText = (title: string) => section(title)?.textContent?.replace(/\s+/g, " ") ?? "";
const rows = (title: string) =>
  [...section(title)!.querySelectorAll("tbody tr")].map((row) =>
    [...row.querySelectorAll("td")].map((cell) => cell.textContent?.trim()));

it("shows each section of the report", async () => {
  const { calls, closed } = open();
  await vi.waitFor(() => expect(section("Overview")).not.toBeNull());
  expect(dialog().open).toBe(true);
  // The default period, asked once.
  expect(calls).toEqual([["usage/report", { days: 30 }]]);
  expect(text()).toContain("Last 30 days");
  expect(text()).toContain("Oct 20, 2026 – Oct 22, 2026");
  // The caveat: JT's counts are estimates, the provider's bill is the record.
  expect(text()).toContain("These are JT's own counts and estimates at list prices; your provider's bill is the record.");
  // Sections in the report's order.
  expect([...dialog().querySelectorAll("section")].map((element) => element.getAttribute("aria-label"))).toEqual([
    "Overview", "Cost", "Models", "Sources", "Top tools", "Activity", "Notable runs",
  ]);
  expect(sectionText("Overview")).toContain("Runs3");
  expect(sectionText("Overview")).toContain("Input tokens150,000");
  expect(sectionText("Overview")).toContain("Total tokens199,000");
  expect(sectionText("Overview")).toContain("Active time~1h 30m");
  expect(sectionText("Overview")).toContain("Average run~30m");
  expect(sectionText("Overview")).toContain("Tokens per run66,333");
  // Models in the report's order, with their runs and tokens.
  const models = rows("Models");
  expect(models[0]).toEqual(["gpt-6", "1", "105,000", "~$1.23"]);
  expect(models.map((row) => row[0])).toEqual(["gpt-6", "qwen3.8-max", "gpt-5.6"]);
  // Sources by JT's own names.
  expect(rows("Sources")).toEqual([
    ["Conversations", "2", "8", "116,000"], ["Voice", "1", "2", "11,000"], ["Scheduled runs", "1", "2", "32,000"],
  ]);
  // The top fifteen tools, with the rest counted.
  expect(rows("Top tools")).toHaveLength(15);
  expect(rows("Top tools")[0]).toEqual(["shell", "4", "20.0%"]);
  expect(sectionText("Top tools")).toContain("… and 2 more tools");
  // Each weekday, the busiest hours and the best streak.
  expect(section("Activity")!.querySelectorAll(".usage-weekday")).toHaveLength(7);
  expect(sectionText("Activity")).toContain("Peak hours3PM (2), 9AM (1)");
  expect(sectionText("Activity")).toContain("Active days2");
  expect(sectionText("Activity")).toContain("Best streak2 consecutive days");
  // A run JT no longer has is shown by its id.
  expect(sectionText("Notable runs")).toContain("Longest run1h (Oct 20, Trip planning)");
  expect(sectionText("Notable runs")).toContain("Most tokens105,000 tokens (Oct 22, delegation-7)");
  button("Done").click();
  await closed;
});

it("an empty period says so", async () => {
  const empty: UsageReportResponse = {
    days: 30, source: null, generatedAt: LAST, overview: null, models: [], sources: [], tools: [], activity: null, notable: [],
  };
  const { closed } = open(() => empty);
  await vi.waitFor(() => expect(text()).toContain("No usage in the last 30 days."));
  expect(dialog().querySelectorAll("section")).toHaveLength(0);
  expect(text()).not.toContain("$");
  // The periods stay offered.
  expect(button("7d")).toBeDefined();
  button("Done").click();
  await closed;
});

it("included and unknown runs are listed, never shown as $0", async () => {
  const { closed } = open();
  await vi.waitFor(() => expect(section("Cost")).not.toBeNull());
  expect(sectionText("Cost")).toContain("Estimated~$1.23");
  expect(sectionText("Cost")).toContain("Included1 run (subscription, no provider invoice)");
  expect(sectionText("Cost")).toContain("Unknown1 run (no pricing data)");
  expect(sectionText("Cost")).toContain("No price forqwen3.8-max");
  // Each model's cost: the estimate, or its status in place of the report's "$0.00".
  const costs = rows("Models").map((row) => [row[0], row[3]]);
  expect(costs).toEqual([["gpt-6", "~$1.23"], ["qwen3.8-max", "Unknown"], ["gpt-5.6", "Included"]]);
  expect(text()).not.toContain("$0.00");
  button("Done").click();
  await closed;
});

it("a subscription sign-in reads as not billed per token, never as $ or unknown", async () => {
  const signedIn = report();
  signedIn.overview = { ...signedIn.overview!, runs: 4, subscriptionCostRuns: 1 };
  signedIn.models.push({
    model: "claude-sonnet-4-6", runs: 1, apiCalls: 3, toolCalls: 1, tokens: tokens(20_000, 500), costNanos: 0,
    costLabel: "subscription, not billed per token", costStatus: "subscription", hasPricing: true,
  });
  const { closed } = open(() => signedIn);
  await vi.waitFor(() => expect(section("Cost")).not.toBeNull());
  try {
    expect(sectionText("Cost")).toContain("Subscription1 run, not billed per token");
    // A ChatGPT sign-in stays included.
    expect(sectionText("Cost")).toContain("Included1 run (subscription, no provider invoice)");
    expect(sectionText("Cost")).toContain("Unknown1 run (no pricing data)");
    expect(sectionText("Cost")).toContain("No price forqwen3.8-max");
    const costs = rows("Models").map((row) => [row[0], row[3]]);
    expect(costs).toEqual([
      ["gpt-6", "~$1.23"], ["qwen3.8-max", "Unknown"], ["gpt-5.6", "Included"],
      ["claude-sonnet-4-6", "Subscription, not billed per token"],
    ]);
    expect(text()).not.toContain("$0.00");
  } finally {
    button("Done").click();
    await closed;
  }
});

it("a period button asks for that many days", async () => {
  const { calls, closed } = open();
  await vi.waitFor(() => expect(section("Overview")).not.toBeNull());
  expect(button("30d").getAttribute("aria-pressed")).toBe("true");
  button("7d").click();
  await vi.waitFor(() => expect(calls).toHaveLength(2));
  expect(calls[1]).toEqual(["usage/report", { days: 7 }]);
  await vi.waitFor(() => expect(text()).toContain("Last 7 days"));
  expect(button("7d").getAttribute("aria-pressed")).toBe("true");
  expect(button("30d").getAttribute("aria-pressed")).toBe("false");
  button("90d").click();
  await vi.waitFor(() => expect(calls).toHaveLength(3));
  expect(calls[2]).toEqual(["usage/report", { days: 90 }]);
  button("Done").click();
  await closed;
});

it("refresh asks again", async () => {
  let answers = 0;
  const { calls, closed } = open(() => {
    answers += 1;
    const next = report();
    return answers === 1 ? next : { ...next, overview: { ...next.overview!, runs: 4 } };
  });
  await vi.waitFor(() => expect(sectionText("Overview")).toContain("Runs3"));
  button("Refresh").click();
  await vi.waitFor(() => expect(sectionText("Overview")).toContain("Runs4"));
  expect(calls).toEqual([["usage/report", { days: 30 }], ["usage/report", { days: 30 }]]);
  button("Done").click();
  await closed;
});

it("does not show another period's report while loading or after an error", async () => {
  const pending = deferred<UsageReportResponse>();
  const { closed } = open((params) => params.days === 30 ? report() : pending.promise);
  await vi.waitFor(() => expect(section("Overview")).not.toBeNull());
  button("7d").click();
  const sectionsWhileLoading = dialog().querySelectorAll("section").length;
  const loadingText = text();
  pending.reject(new Error("Report unavailable"));
  await vi.waitFor(() => expect(text()).toContain("Report unavailable"));
  try {
    expect(sectionsWhileLoading).toBe(0);
    expect(loadingText).toContain("Loading…");
    expect(dialog().querySelectorAll("section")).toHaveLength(0);
    expect(text()).toContain("Last 7 days");
    expect(button("Refresh").disabled).toBe(false);
  } finally {
    button("Done").click();
    await closed;
  }
});

it("keeps the latest period when an earlier request finishes later", async () => {
  const earlier = deferred<UsageReportResponse>();
  const { closed } = open((params) => params.days === 7 ? earlier.promise : report(params.days ?? 30));
  await vi.waitFor(() => expect(section("Overview")).not.toBeNull());
  button("7d").click();
  button("90d").click();
  await vi.waitFor(() => expect(section("Overview")).not.toBeNull());
  earlier.resolve({ ...report(7), overview: null });
  await new Promise((resolve) => setTimeout(resolve, 0));
  try {
    expect(text()).toContain("Last 90 days");
    expect(section("Overview")).not.toBeNull();
    expect(text()).not.toContain("No usage");
    expect(button("90d").getAttribute("aria-pressed")).toBe("true");
  } finally {
    button("Done").click();
    await closed;
  }
});

it.each(["included", "subscription", "unknown"] as const)("keeps a model's known cost when its latest call is %s", async (status) => {
  const mixed = report();
  mixed.models[0].costStatus = status;
  const { closed } = open(() => mixed);
  await vi.waitFor(() => expect(section("Models")).not.toBeNull());
  try {
    expect(rows("Models")[0]).toEqual(["gpt-6", "1", "105,000", "~$1.23"]);
  } finally {
    button("Done").click();
    await closed;
  }
});
