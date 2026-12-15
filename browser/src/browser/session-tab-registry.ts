import { createDeferred } from "#host/extension-shared";
import { normalizeOptionalLowercaseString } from "#host/string-coerce-runtime";
/**
 * Session-owned browser tabs. Host-local durable ownership is canonical in
 * service's SQLite state; all other tabs remain process-local.
 */
import {
  captureBrowserSessionTabAuthority,
  isBrowserStateRuntimeCurrent,
  readCurrentBrowserState,
  type BrowserSessionTabAuthority,
} from "../browser-runtime-state.js";
import {
  type CleanupKind,
  type CloseParams,
  closeDurableTab,
  isIgnorableTabCloseError,
} from "./session-tab-cleanup-claim.js";
import {
  deleteVolatileRegistrations,
  sameVolatileSessionTab,
  type VolatileSessionTab as VolatileTab,
  volatileRegistrationsForTarget,
  volatileSessionTabTargetKey,
  volatileTabCleanupByTarget,
  volatileTabsBySession,
} from "./session-tab-process-state.js";
import { withBrowserSessionTabOperation } from "./session-tab-store.js";
import {
  selectStaleTrackedTabs,
  selectTrackedTabsForSessions,
} from "./session-tab-sweep-selection.js";
import { readDurableTabs, resolveVolatile, type DurableTab } from "./session-tab-tracking.js";

export {
  filterTrackedSessionBrowserTabs,
  trackSessionBrowserTab,
  touchSessionBrowserTab,
  untrackSessionBrowserTab,
} from "./session-tab-tracking.js";

type TrackedTab = VolatileTab | DurableTab;

function readVolatileTabs(sessionKeys?: ReadonlySet<string>): Map<string, VolatileTab[]> {
  const current = volatileTabsBySession();
  const volatile = new Map<string, VolatileTab[]>();
  for (const sessionKey of sessionKeys ?? current.keys()) {
    const tabs = current.get(sessionKey);
    if (tabs) {
      volatile.set(sessionKey, Array.from(tabs.values()));
    }
  }
  return volatile;
}

async function performVolatileCleanup(
  candidate: VolatileTab,
  params: CloseParams,
  cleanupKind: CleanupKind,
): Promise<number> {
  const inFlight = volatileTabCleanupByTarget();
  const targetKey = volatileSessionTabTargetKey(candidate);
  const resolveCurrent = () => {
    const current = resolveVolatile(candidate)?.tab;
    return current?.registration === candidate.registration &&
      (cleanupKind !== "sweep" || sameVolatileSessionTab(current, candidate))
      ? current
      : undefined;
  };
  while (true) {
    if (params.isCurrent?.() === false) {
      return 0;
    }
    const current = resolveCurrent();
    if (!current) {
      return 0;
    }
    const existing = inFlight.get(targetKey);
    if (existing) {
      await existing.promise;
      if (existing.registrations.some((owned) => owned.registration === candidate.registration)) {
        return 0;
      }
      continue;
    }

    const { promise: cleanup, resolve: complete } = createDeferred<number>();
    // Preparation and dispatch share one reservation, including reentrant closers.
    // Completion retires only the acquired registrations.
    const owner = { registrations: volatileRegistrationsForTarget(targetKey), promise: cleanup };
    const performClose = async () => {
      let tab = current;
      let closeTab = params.closeTab;
      try {
        if (!closeTab) {
          const { browserCloseTabByRawTargetId } = await import("./client.js");
          const latest = resolveCurrent();
          if (!latest) {
            // No dispatch occurred: a lifecycle joiner may retry a touched sweep.
            owner.registrations = [];
            return 0;
          }
          tab = latest;
          closeTab = ({ baseUrl, targetId, profile }) =>
            browserCloseTabByRawTargetId(baseUrl, targetId, { profile });
        }
        if (closeTab) {
          await closeTab({
            targetId: tab.targetId,
            ...(tab.route.baseUrl ? { baseUrl: tab.route.baseUrl } : {}),
            ...(tab.profile ? { profile: tab.profile } : {}),
          });
        }
      } catch (error) {
        if (closeTab && isIgnorableTabCloseError(error)) {
          deleteVolatileRegistrations(owner.registrations);
          return 0;
        }
        params.onWarn?.(`failed to close tracked browser tab ${tab.targetId}: ${String(error)}`);
        return 0;
      }
      deleteVolatileRegistrations(owner.registrations);
      return 1;
    };
    inFlight.set(targetKey, owner);
    try {
      complete(performClose());
      return await cleanup;
    } finally {
      // Queued handoff callers must see the reservation until its completion settles.
      if (inFlight.get(targetKey) === owner) {
        inFlight.delete(targetKey);
      }
    }
  }
}

async function closeTrackedTabs(
  tabs: TrackedTab[],
  params: CloseParams & { cleanupKind: CleanupKind; now?: number },
): Promise<number> {
  let closed = 0;
  const now = params.now ?? Date.now();
  for (const tab of tabs) {
    closed +=
      tab.kind === "durable"
        ? await closeDurableTab(tab, params, now, params.cleanupKind)
        : await performVolatileCleanup(tab, params, params.cleanupKind);
  }
  return closed;
}

async function withTrackedTabCleanup<T>(
  authority: BrowserSessionTabAuthority,
  cleanup: () => Promise<T>,
): Promise<T> {
  // Whole cleanup lifetimes remain drainable without becoming dependencies of
  // their nested per-tab admissions.
  return authority.runtime
    ? await withBrowserSessionTabOperation(Symbol("cleanup"), authority, cleanup)
    : await cleanup();
}

function isCleanupCurrent(params: CloseParams): boolean {
  return isBrowserStateRuntimeCurrent(params.authority?.runtime, params.isCurrent);
}

async function prepareTrackedTabCleanup(params: CloseParams) {
  const durable = await readCurrentBrowserState(
    params.authority?.runtime,
    () => readDurableTabs(params.onWarn, params.authority),
    params.isCurrent,
  );
  return isCleanupCurrent(params) ? durable : undefined;
}

/** Closes and untracks tabs for the supplied session keys. */
export async function closeTrackedBrowserTabsForSessions(
  input: CloseParams & { sessionKeys: Array<string | undefined>; now?: number },
): Promise<number> {
  const params = {
    ...input,
    authority: captureBrowserSessionTabAuthority(input.authority),
  };
  const sessionKeys = new Set(
    params.sessionKeys
      .map((key) => normalizeOptionalLowercaseString(key))
      .filter((key) => key !== undefined),
  );
  const volatile = readVolatileTabs(sessionKeys);
  return await withTrackedTabCleanup(params.authority, async () => {
    if (params.isCurrent?.() === false) {
      return 0;
    }
    // Without durable state, preserve immediate dispatch of the captured registration.
    const durable = params.authority.runtime ? await prepareTrackedTabCleanup(params) : [];
    if (!durable || !isCleanupCurrent(params)) {
      return 0;
    }
    const tabs = selectTrackedTabsForSessions({
      durable,
      volatile,
      sessionKeys,
    });
    return await closeTrackedTabs(tabs, {
      ...params,
      cleanupKind: "lifecycle",
    });
  });
}

/** Closes and untracks stale, pending, or excess browser tabs. */
export async function sweepTrackedBrowserTabs(
  input: CloseParams & {
    now?: number;
    idleMs?: number;
    maxTabsPerSession?: number;
    ordinaryCleanup?: boolean;
  },
): Promise<number> {
  const params = {
    ...input,
    authority: captureBrowserSessionTabAuthority(input.authority),
  };
  const volatile =
    params.ordinaryCleanup === false ? [] : Array.from(readVolatileTabs().values()).flat();
  return await withTrackedTabCleanup(params.authority, async () => {
    const now = params.now ?? Date.now();
    const durable = params.authority.runtime ? await prepareTrackedTabCleanup(params) : [];
    if (!durable || !isCleanupCurrent(params)) {
      return 0;
    }
    if (params.ordinaryCleanup === false) {
      return await closeTrackedTabs(
        durable.filter((tab) => tab.cleanupKind === "lifecycle"),
        { ...params, now, cleanupKind: "lifecycle" },
      );
    }
    return await closeTrackedTabs(
      selectStaleTrackedTabs({
        tabs: [...durable, ...volatile],
        now,
        idleMs: params.idleMs,
        maxTabsPerSession: params.maxTabsPerSession,
      }),
      { ...params, now, cleanupKind: "sweep" },
    );
  });
}
