import type { KeyedStore } from "#host/keyed-store";
import { describe, expect, it } from "vitest";
import {
  configureSystemProfileImportStateStore,
  dismissSystemProfileImportPrompt,
  readSystemProfileImportState,
  recordSystemProfileImport,
  resolveSuggestedImportTarget,
  type SystemProfileImportState,
} from "./system-profile-import-state.js";

function createMemoryStore(): KeyedStore<SystemProfileImportState> {
  const values = new Map<string, SystemProfileImportState>();
  const store: KeyedStore<SystemProfileImportState> = {
    register: async (key, value) => {
      values.set(key, value);
    },
    lookup: async (key) => values.get(key),
    delete: async (key) => values.delete(key),
    entries: async () => [],
    clear: async () => values.clear(),
    observe: async (key) => ({
      value: values.get(key),
      comparison: JSON.stringify(values.get(key)),
    }),
    compareAndApply: async (key, comparison, intent) => {
      if (JSON.stringify(values.get(key)) !== comparison) {
        return {
          status: "conflict",
          current: { value: values.get(key), comparison: JSON.stringify(values.get(key)) },
        };
      }
      if (intent.action === "keep") {
        return { status: "unchanged" };
      }
      if (intent.action === "delete") {
        return { status: values.delete(key) ? "applied" : "unchanged" };
      }
      values.set(key, intent.value);
      return { status: "applied" };
    },
    withCurrent: () => store,
  };
  return store;
}

describe("system profile import state", () => {
  it("persists dismiss and successful import outcomes", async () => {
    configureSystemProfileImportStateStore(createMemoryStore());

    await dismissSystemProfileImportPrompt(10);
    expect(await readSystemProfileImportState()).toEqual({
      version: 1,
      status: "dismissed",
      updatedAt: 10,
    });

    await recordSystemProfileImport(
      { browser: "chrome", systemProfile: "Default", targetProfile: "imported" },
      20,
    );
    expect(await readSystemProfileImportState()).toEqual({
      version: 1,
      status: "imported",
      browser: "chrome",
      systemProfile: "Default",
      targetProfile: "imported",
      updatedAt: 20,
    });
  });

  it("reuses only the recorded target and otherwise avoids collisions", () => {
    expect(resolveSuggestedImportTarget({ profileNames: ["jt"] })).toBe("imported");
    expect(resolveSuggestedImportTarget({ profileNames: ["jt", "imported"] })).toBe("imported-2");
    expect(
      resolveSuggestedImportTarget({
        profileNames: ["jt", "imported", "imported-2"],
        state: {
          version: 1,
          status: "imported",
          browser: "chrome",
          systemProfile: "Default",
          targetProfile: "imported-2",
          updatedAt: 20,
        },
      }),
    ).toBe("imported-2");
  });
});
