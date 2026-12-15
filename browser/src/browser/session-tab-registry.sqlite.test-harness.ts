import path from "node:path";
import { DatabaseSync } from "node:sqlite";
import type { ServiceConfig } from "#host/config-contracts";
import {
  closeKeyedStateDatabase,
  openKeyedStore as openServiceKeyedStore,
  type KeyedStore,
  type OpenKeyedStoreOptions,
} from "#host/keyed-store";
import {
  clearRuntimeConfigSnapshot,
  setRuntimeConfigSnapshot,
} from "#host/runtime-config-snapshot";
import { afterEach, beforeEach, vi } from "vitest";
import { importFreshModule, useAutoCleanupTempDirTracker } from "../../test-support.js";
import type { closeTrackedCdpTarget } from "./cdp.helpers.js";
import type { RegistryModule } from "./session-tab-registry.sqlite.test-helpers.js";
import {
  ensureBrowserSessionTabStoreReady,
  initializeBrowserSessionTabStore,
} from "./session-tab-store.js";

const tempDirs = useAutoCleanupTempDirTracker(afterEach);

const cdpMocks = vi.hoisted(() => ({
  closeTrackedCdpTarget: vi.fn<typeof closeTrackedCdpTarget>(),
}));

export { cdpMocks };

vi.mock("./cdp.helpers.js", async (importOriginal) => ({
  ...(await importOriginal<typeof import("./cdp.helpers.js")>()),
  closeTrackedCdpTarget: cdpMocks.closeTrackedCdpTarget,
}));

export function clearProcessLocalTabState(): void {
  const state = globalThis as Record<symbol, unknown>;
  for (const name of [
    "jt.browser.session-tabs.volatile",
    "jt.browser.session-tabs.volatile-cleanup",
    "jt.browser.session-tabs.active-durable-keys",
    "jt.browser.session-tabs.cold-native-activity",
    "jt.browser.session-tabs.interaction-storage-keys",
    "jt.browser.session-tabs.exact-interaction-storage-keys",
    "jt.browser.session-tabs.volatile-aliases",
    "jt.browser.session-tabs.exact-volatile-aliases",
  ]) {
    delete state[Symbol.for(name)];
  }
}

/** A synchronous view of the persisted session-tab namespace in the service's `state.sqlite`. */
export type SyncKeyedStoreView = {
  register(key: string, value: unknown): void;
  lookup(key: string): unknown;
  entries(): Array<{ key: string; value: unknown; createdAt: number }>;
  clear(): void;
};

const SESSION_TABS_NAMESPACE = "browser.session-tabs";

function openSessionTabsView(): SyncKeyedStoreView {
  const home = process.env.JT_BROWSER_HOME;
  if (!home) {
    throw new Error("JT_BROWSER_HOME is not set");
  }
  const file = path.join(home, "state.sqlite");
  const withDb = <T>(run: (db: DatabaseSync) => T): T => {
    // The harness installs the service's store before each test, which creates the table.
    const db = new DatabaseSync(file);
    try {
      return run(db);
    } finally {
      db.close();
    }
  };
  return {
    register(key, value) {
      withDb((db) =>
        db
          .prepare(
            `INSERT INTO keyed_state (namespace, key, value, created_at) VALUES (?, ?, ?, ?)
             ON CONFLICT (namespace, key) DO UPDATE SET value = excluded.value`,
          )
          .run(SESSION_TABS_NAMESPACE, key, JSON.stringify(value), Date.now()),
      );
    },
    lookup(key) {
      const row = withDb(
        (db) =>
          db
            .prepare("SELECT value FROM keyed_state WHERE namespace = ? AND key = ?")
            .get(SESSION_TABS_NAMESPACE, key) as { value: string } | undefined,
      );
      return row ? JSON.parse(row.value) : undefined;
    },
    entries() {
      return withDb((db) =>
        (
          db
            .prepare(
              "SELECT key, value, created_at FROM keyed_state WHERE namespace = ? ORDER BY key",
            )
            .all(SESSION_TABS_NAMESPACE) as Array<{
            key: string;
            value: string;
            created_at: number;
          }>
        ).map((row) => ({ key: row.key, value: JSON.parse(row.value), createdAt: row.created_at })),
      );
    },
    clear() {
      withDb((db) =>
        db.prepare("DELETE FROM keyed_state WHERE namespace = ?").run(SESSION_TABS_NAMESPACE),
      );
    },
  };
}

export function installSessionTabRegistrySqliteHarness() {
  const originalHome = process.env.JT_BROWSER_HOME;
  let freshModuleCounter = 0;

  function openStore(): SyncKeyedStoreView {
    return openSessionTabsView();
  }

  async function installRuntime(
    openKeyedStore: (options: OpenKeyedStoreOptions) => KeyedStore<unknown> = (options) =>
      openServiceKeyedStore(options),
  ): Promise<void> {
    initializeBrowserSessionTabStore({
      state: { openKeyedStore: openKeyedStore as typeof openServiceKeyedStore },
    });
    await ensureBrowserSessionTabStoreReady();
  }

  async function freshRegistry(label: string): Promise<RegistryModule> {
    freshModuleCounter += 1;
    return await importFreshModule<RegistryModule>(
      import.meta.url,
      `./session-tab-registry.js?durable=${label}-${freshModuleCounter}`,
    );
  }

  beforeEach(async () => {
    clearRuntimeConfigSnapshot();
    clearProcessLocalTabState();
    closeKeyedStateDatabase();
    process.env.JT_BROWSER_HOME = tempDirs.make("jt-browser-tabs-");
    await installRuntime();
    openStore().clear();
    cdpMocks.closeTrackedCdpTarget
      .mockReset()
      .mockImplementation(async ({ closeIfCurrent }) =>
        closeIfCurrent
          ? await closeIfCurrent(async () => ({ status: "closed" }))
          : { status: "closed" },
      );
  });

  afterEach(() => {
    clearRuntimeConfigSnapshot();
    clearProcessLocalTabState();
    closeKeyedStateDatabase();
    if (originalHome === undefined) {
      delete process.env.JT_BROWSER_HOME;
    } else {
      process.env.JT_BROWSER_HOME = originalHome;
    }
  });

  return { openStore, installRuntime, freshRegistry };
}

export function setBrowserProfileConfig(): void {
  const config = {
    browser: {
      defaultProfile: "remote",
      profiles: {
        remote: {
          driver: "existing-session",
          cdpUrl: "http://127.0.0.1:9222",
        },
      },
    },
  } satisfies ServiceConfig;
  setRuntimeConfigSnapshot(config);
}
