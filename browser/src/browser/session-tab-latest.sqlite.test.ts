// The tab a session used last, the one Take control brings to the front, across durable and process-local
// tracking.
import { describe, expect, it } from "vitest";
import { installSessionTabRegistrySqliteHarness } from "./session-tab-registry.sqlite.test-harness.js";
import { durableOwnership as ownership } from "./session-tab-registry.sqlite.test-helpers.js";
import { touchSessionBrowserTab, trackSessionBrowserTab } from "./session-tab-registry.js";
import { readLatestSessionBrowserTab } from "./session-tab-tracking.js";

describe("the latest tab of a session", () => {
  const { openStore } = installSessionTabRegistrySqliteHarness();

  it("is the most recently used of its durable and process-local tabs", async () => {
    await trackSessionBrowserTab({
      sessionKey: "worker-thread",
      targetId: "DURABLE-TAB",
      profile: "jt",
      ownership: ownership("DURABLE-TAB"),
      now: 1_000,
    });
    await trackSessionBrowserTab({
      sessionKey: "worker-thread",
      targetId: "volatile-tab",
      profile: "jt",
      now: 2_000,
    });
    expect(openStore().entries()).toHaveLength(1);
    expect(await readLatestSessionBrowserTab("Worker-Thread")).toEqual({
      targetId: "volatile-tab",
      profile: "jt",
    });

    await touchSessionBrowserTab({
      sessionKey: "worker-thread",
      targetId: "DURABLE-TAB",
      profile: "jt",
      now: 3_000,
    });
    expect(await readLatestSessionBrowserTab("worker-thread")).toEqual({
      targetId: "DURABLE-TAB",
      profile: "jt",
    });
  });

  it("leaves out other sessions and tabs of another browser-control server", async () => {
    await trackSessionBrowserTab({
      sessionKey: "worker-thread",
      targetId: "own-tab",
      profile: "jt",
      now: 1_000,
    });
    await trackSessionBrowserTab({
      sessionKey: "worker-thread",
      targetId: "remote-tab",
      route: { kind: "browser-control", baseUrl: "http://127.0.0.1:9999" },
      profile: "jt",
      now: 2_000,
    });
    await trackSessionBrowserTab({
      sessionKey: "other-thread",
      targetId: "other-tab",
      profile: "jt",
      now: 3_000,
    });

    expect(await readLatestSessionBrowserTab("worker-thread")).toEqual({
      targetId: "own-tab",
      profile: "jt",
    });
    expect(await readLatestSessionBrowserTab("thread-without-tabs")).toBeUndefined();
    expect(await readLatestSessionBrowserTab("  ")).toBeUndefined();
  });
});
