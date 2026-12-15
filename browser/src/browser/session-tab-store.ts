import { createHash } from "node:crypto";
import { createSubsystemLogger } from "#host/runtime-env";
import type { OpenKeyedStoreOptions, KeyedStore } from "#host/keyed-store";
import { z } from "zod";
import {
  getBrowserStateRuntime,
  getOptionalBrowserStateRuntime,
  setBrowserStateRuntime,
  type BrowserStateRuntime,
  type BrowserSessionTabOperationKey,
  type BrowserSessionTabAuthority,
} from "../browser-runtime-state.js";
import {
  clearDurableTabAliases,
  rememberDurableTabAliases,
  resetDurableTabAliases,
} from "./session-tab-ephemeral-aliases.js";
import {
  activeDurableStorageKeys,
  forgetColdNativeActivity,
  readColdNativeActivity,
} from "./session-tab-process-state.js";

const BROWSER_SESSION_TABS_NAMESPACE = "browser.session-tabs";
const BROWSER_SESSION_TABS_MAX_ENTRIES = 5_000;
const logger = createSubsystemLogger("browser");

const browserSessionTimestampSchema = z.number().finite().nonnegative();
const browserProfileAliasSchema = z
  .string()
  .min(1)
  .refine((value) => value === value.trim().toLowerCase());
const browserSessionTabRecordSchema = z
  .looseObject({
    version: z.literal(1),
    sessionKey: z.string().min(1),
    nativeTargetId: z.string().min(1),
    profile: z.string().min(1),
    profileAliases: z.array(browserProfileAliasSchema).min(1).optional(),
    profileFingerprint: z.string().min(1),
    browserInstanceFingerprint: z.string().min(1),
    interactionTargetKind: z.enum(["native", "opaque"]),
    trackedAt: browserSessionTimestampSchema,
    lastUsedAt: browserSessionTimestampSchema,
    cleanupRequestedAt: browserSessionTimestampSchema.optional(),
    cleanupAttemptToken: z.string().min(1).optional(),
    cleanupKind: z.enum(["lifecycle", "sweep"]).optional(),
  })
  .superRefine((record, context) => {
    if (record.profileAliases) {
      const canonical = [...new Set(record.profileAliases)].toSorted(
        compareBrowserSessionTabProfileAliases,
      );
      if (
        canonical.includes(record.profile) ||
        !canonical.every((entry, index) => entry === record.profileAliases?.[index])
      ) {
        context.addIssue({ code: "custom", message: "profile aliases must be canonical" });
      }
    }
    const cleanupFieldCount = [
      record.cleanupRequestedAt,
      record.cleanupAttemptToken,
      record.cleanupKind,
    ].filter((value) => value !== undefined).length;
    if (cleanupFieldCount !== 0 && cleanupFieldCount !== 3) {
      context.addIssue({ code: "custom", message: "cleanup fields must be all present or absent" });
    }
    if (Object.hasOwn(record, "baseUrl") || Object.hasOwn(record, "interactionTargetId")) {
      context.addIssue({ code: "custom", message: "retired browser tab fields are not allowed" });
    }
  });

export type BrowserSessionTabRecord = z.infer<typeof browserSessionTabRecordSchema>;

type BrowserSessionTabStoreRuntime = {
  state: {
    openKeyedStore: <T>(options: OpenKeyedStoreOptions) => KeyedStore<T>;
  };
};

/** Opens and publishes Browser's canonical durable tab store when the service starts. */
export function initializeBrowserSessionTabStore(runtime: BrowserSessionTabStoreRuntime) {
  const state: ReturnType<typeof getBrowserStateRuntime> = {
    sessionTabs: runtime.state.openKeyedStore<unknown>({
      namespace: BROWSER_SESSION_TABS_NAMESPACE,
      maxEntries: BROWSER_SESSION_TABS_MAX_ENTRIES,
      overflowPolicy: "reject-new",
    }),
    sessionTabOperations: new Map(),
  };
  setBrowserStateRuntime(state);
  resetDurableTabAliases();
  return state;
}

export async function ensureBrowserSessionTabStoreReady(
  runtime = getOptionalBrowserStateRuntime(),
): Promise<void> {
  if (!runtime) {
    return;
  }
  const initialization = (runtime.sessionTabInitialization ??= (async () => {
    const entries = await getBrowserSessionTabStore({ runtime }).entries();
    assertBrowserSessionTabAuthority({ runtime });
    for (const entry of entries) {
      const record = parseBrowserSessionTabRecord(entry.value);
      if (!record || browserSessionTabStorageKey(record) !== entry.key) {
        continue;
      }
      rememberDurableTabAliases(
        {
          sessionKey: record.sessionKey,
          targetId: record.nativeTargetId,
          profile: record.profile,
        },
        [],
        entry.key,
        record.profileAliases,
      );
    }
  })());
  try {
    await initialization;
  } catch (error) {
    if (runtime.sessionTabInitialization === initialization) {
      runtime.sessionTabInitialization = undefined;
    }
    throw error;
  }
  assertBrowserSessionTabAuthority({ runtime });
}

export async function drainBrowserSessionTabStore(runtime: BrowserStateRuntime): Promise<void> {
  await runtime.sessionTabInitialization?.catch(() => {});
  while (runtime.sessionTabOperations.size > 0) {
    await Promise.allSettled([...runtime.sessionTabOperations.values()]);
  }
}

export function assertBrowserSessionTabAuthority(authority: BrowserSessionTabAuthority) {
  const runtime = authority.runtime ?? getBrowserStateRuntime();
  if (getOptionalBrowserStateRuntime() !== runtime) {
    throw new Error("Browser session tab store owner changed");
  }
  authority.assertCurrent?.();
}

export function getBrowserSessionTabStore(authority: BrowserSessionTabAuthority = {}) {
  const runtime = authority.runtime ?? getBrowserStateRuntime();
  const withCurrent = runtime.sessionTabs.withCurrent;
  if (!withCurrent) {
    throw new Error("Browser session tab store requires worker comparison support");
  }
  return withCurrent({
    assertCurrent: () => assertBrowserSessionTabAuthority({ ...authority, runtime }),
  });
}

export function getOptionalBrowserSessionTabStore(authority: BrowserSessionTabAuthority = {}) {
  return authority.runtime || getOptionalBrowserStateRuntime()
    ? getBrowserSessionTabStore(authority)
    : undefined;
}

export async function withBrowserSessionTabOperation<T>(
  keys: BrowserSessionTabOperationKey | string[],
  authority: BrowserSessionTabAuthority,
  operation: (store: ReturnType<typeof getBrowserSessionTabStore>) => Promise<T>,
  dependencies: Promise<void>[] = [],
): Promise<T> {
  const runtime = authority.runtime ?? getBrowserStateRuntime();
  const store = getBrowserSessionTabStore({ ...authority, runtime });
  const selected = Array.isArray(keys) ? [...new Set(keys)] : [keys];
  const previous = selected.flatMap((key) => runtime.sessionTabOperations.get(key) ?? []);
  const pending = Promise.all([...previous, ...dependencies]).then(async () => {
    assertBrowserSessionTabAuthority({ ...authority, runtime });
    return await operation(store);
  });
  const settled = pending.then(
    () => {},
    () => {},
  );
  for (const key of selected) {
    runtime.sessionTabOperations.set(key, settled);
  }
  try {
    return await pending;
  } finally {
    for (const key of selected) {
      if (runtime.sessionTabOperations.get(key) === settled) {
        runtime.sessionTabOperations.delete(key);
      }
    }
  }
}

/** Hold same-process mutation admission through the fresh read and synchronous effect dispatch. */
export async function dispatchBrowserSessionTabIfCurrent<T>(
  key: string,
  predicate: (current: unknown) => boolean,
  dispatch: () => Promise<T>,
  authority: BrowserSessionTabAuthority = {},
): Promise<T | undefined> {
  const captured = { ...authority, runtime: authority.runtime ?? getBrowserStateRuntime() };
  const dispatched = await withBrowserSessionTabOperation(key, captured, async (store) => {
    if (!predicate(await store.lookup(key))) {
      return undefined;
    }
    assertBrowserSessionTabAuthority(captured);
    // Do not retain admission while the network response is pending.
    return { result: dispatch() };
  });
  return await dispatched?.result;
}

export function browserSessionTabStorageKey(record: {
  sessionKey: string;
  nativeTargetId: string;
  profileFingerprint: string;
  browserInstanceFingerprint: string;
}): string {
  return `sha256:${createHash("sha256")
    .update(
      JSON.stringify([
        record.sessionKey,
        record.nativeTargetId,
        record.profileFingerprint,
        record.browserInstanceFingerprint,
      ]),
    )
    .digest("hex")}`;
}

export function browserSessionTabNativeIdentity(
  record: Pick<BrowserSessionTabRecord, "sessionKey" | "profile" | "nativeTargetId">,
): string {
  return `${record.sessionKey}\u0000${record.profile}\u0000${record.nativeTargetId}`;
}

export function compareBrowserSessionTabProfileAliases(left: string, right: string): number {
  return left < right ? -1 : left > right ? 1 : 0;
}

export function parseBrowserSessionTabRecord(value: unknown): BrowserSessionTabRecord | undefined {
  const parsed = browserSessionTabRecordSchema.safeParse(value);
  return parsed.success ? parsed.data : undefined;
}

export function sameBrowserSessionTabRecord(
  left: BrowserSessionTabRecord,
  right: BrowserSessionTabRecord,
): boolean {
  return (
    left.version === right.version &&
    left.sessionKey === right.sessionKey &&
    left.nativeTargetId === right.nativeTargetId &&
    left.profile === right.profile &&
    (left.profileAliases?.length ?? 0) === (right.profileAliases?.length ?? 0) &&
    (left.profileAliases ?? []).every((alias, index) => alias === right.profileAliases?.[index]) &&
    left.profileFingerprint === right.profileFingerprint &&
    left.browserInstanceFingerprint === right.browserInstanceFingerprint &&
    left.interactionTargetKind === right.interactionTargetKind &&
    left.trackedAt === right.trackedAt &&
    left.lastUsedAt === right.lastUsedAt &&
    left.cleanupRequestedAt === right.cleanupRequestedAt &&
    left.cleanupAttemptToken === right.cleanupAttemptToken &&
    left.cleanupKind === right.cleanupKind
  );
}

export function withoutBrowserSessionTabCleanup(
  record: BrowserSessionTabRecord,
): BrowserSessionTabRecord {
  const active = { ...record };
  delete active.cleanupRequestedAt;
  delete active.cleanupAttemptToken;
  delete active.cleanupKind;
  return active;
}

async function retireColdNativeActivityIfUnowned(
  store: ReturnType<typeof getBrowserSessionTabStore>,
  identity: string | undefined,
  authority: BrowserSessionTabAuthority,
): Promise<void> {
  if (!identity || readColdNativeActivity(identity) === undefined) {
    return;
  }
  // Only observed cold identities need a scan of the bounded canonical store.
  // Sibling generations still own their activity.
  const entries = await store.entries().catch((error: unknown) => {
    // This read follows an accepted mutation. Preserve conservative activity on
    // failure without turning the committed write into a retry or compensation.
    logger.warn(`Could not retire Browser tab activity: ${String(error)}`);
    return undefined;
  });
  if (!entries) {
    return;
  }
  const hasOwner = entries.some(({ key, value }) => {
    const record = parseBrowserSessionTabRecord(value);
    return (
      record?.interactionTargetKind === "native" &&
      browserSessionTabNativeIdentity(record) === identity &&
      browserSessionTabStorageKey(record) === key
    );
  });
  if (!hasOwner && getOptionalBrowserStateRuntime() === authority.runtime) {
    forgetColdNativeActivity(identity);
  }
}

type BrowserSessionTabUpdate = (current: unknown) => BrowserSessionTabRecord | undefined;
type BrowserSessionTabWriteOptions = BrowserSessionTabAuthority & {
  onCommitted?: (record: BrowserSessionTabRecord) => void;
};

export type BrowserSessionTabSelection = {
  lookup: () => Promise<unknown>;
  update: (
    update: BrowserSessionTabUpdate,
    onCommitted?: (record: BrowserSessionTabRecord) => void,
  ) => Promise<BrowserSessionTabRecord | undefined>;
  deleteIf: (predicate: (current: unknown) => boolean) => Promise<boolean>;
};

export async function withBrowserSessionTabSelection<T>(
  key: string,
  authority: BrowserSessionTabAuthority,
  select: (tab: BrowserSessionTabSelection) => Promise<T>,
): Promise<T> {
  const captured = { ...authority, runtime: authority.runtime ?? getBrowserStateRuntime() };
  return await withBrowserSessionTabOperation(
    key,
    captured,
    async (store) =>
      await select({
        lookup: () => store.lookup(key),
        update: (update, onCommitted) =>
          updateBrowserSessionTabInOperation(store, key, update, { ...captured, onCommitted }),
        deleteIf: (predicate) =>
          deleteBrowserSessionTabInOperation(store, key, predicate, captured),
      }),
  );
}

export async function updateBrowserSessionTab(
  key: string,
  update: BrowserSessionTabUpdate,
  authority: BrowserSessionTabWriteOptions = {},
): Promise<BrowserSessionTabRecord | undefined> {
  return await withBrowserSessionTabSelection(key, authority, (tab) =>
    tab.update(update, authority.onCommitted),
  );
}

export async function deleteBrowserSessionTabIf(
  key: string,
  predicate: (current: unknown) => boolean,
  authority: BrowserSessionTabAuthority = {},
): Promise<boolean> {
  return await withBrowserSessionTabSelection(key, authority, (tab) => tab.deleteIf(predicate));
}

export async function withBrowserSessionTabNativeActivity<T>(
  identity: string,
  authority: BrowserSessionTabAuthority,
  operation: (store: ReturnType<typeof getBrowserSessionTabStore>) => Promise<T>,
): Promise<T> {
  return await withBrowserSessionTabOperation(`native:${identity}`, authority, operation);
}

async function withBrowserSessionTabNativeIdentities<T>(
  records: Array<BrowserSessionTabRecord | undefined>,
  authority: BrowserSessionTabAuthority,
  operation: () => Promise<T>,
): Promise<T> {
  const identities = [
    ...new Set(
      records.flatMap((record) =>
        record?.interactionTargetKind === "native" ? [browserSessionTabNativeIdentity(record)] : [],
      ),
    ),
  ].toSorted();
  const run = async (index: number): Promise<T> => {
    const identity = identities[index];
    return identity === undefined
      ? await operation()
      : await withBrowserSessionTabNativeActivity(identity, authority, () => run(index + 1));
  };
  return await run(0);
}

async function updateBrowserSessionTabInOperation(
  store: ReturnType<typeof getBrowserSessionTabStore>,
  key: string,
  update: BrowserSessionTabUpdate,
  authority: BrowserSessionTabWriteOptions,
): Promise<BrowserSessionTabRecord | undefined> {
  let observed = await store.observe(key);
  while (true) {
    const next = update(observed.value);
    const previous = parseBrowserSessionTabRecord(observed.value);
    const outcome = await withBrowserSessionTabNativeIdentities(
      [previous, next],
      authority,
      async () => {
        const result = await store.compareAndApply(
          key,
          observed.comparison,
          next
            ? { operation: "update", action: "set", value: next }
            : { operation: "update", action: "keep" },
        );
        if (
          result.status === "conflict" ||
          !next ||
          getOptionalBrowserStateRuntime() !== authority.runtime
        ) {
          return result;
        }
        authority.onCommitted?.(next);
        if (
          previous?.interactionTargetKind === "native" &&
          (next.interactionTargetKind !== "native" ||
            browserSessionTabNativeIdentity(previous) !== browserSessionTabNativeIdentity(next))
        ) {
          await retireColdNativeActivityIfUnowned(
            store,
            browserSessionTabNativeIdentity(previous),
            authority,
          );
        }
        return result;
      },
    );
    if (outcome.status === "conflict") {
      observed = outcome.current;
      continue;
    }
    return next;
  }
}

async function deleteBrowserSessionTabInOperation(
  store: ReturnType<typeof getBrowserSessionTabStore>,
  key: string,
  predicate: (current: unknown) => boolean,
  authority: BrowserSessionTabAuthority,
): Promise<boolean> {
  let observed = await store.observe(key);
  while (true) {
    const shouldDelete = observed.value !== undefined && predicate(observed.value);
    const removed = parseBrowserSessionTabRecord(observed.value);
    const outcome = await withBrowserSessionTabNativeIdentities([removed], authority, async () => {
      const result = await store.compareAndApply(key, observed.comparison, {
        operation: "delete",
        action: shouldDelete ? "delete" : "keep",
      });
      if (
        result.status === "conflict" ||
        !shouldDelete ||
        getOptionalBrowserStateRuntime() !== authority.runtime
      ) {
        return result;
      }
      clearDurableTabAliases(key);
      activeDurableStorageKeys().delete(key);
      await retireColdNativeActivityIfUnowned(
        store,
        removed?.interactionTargetKind === "native"
          ? browserSessionTabNativeIdentity(removed)
          : undefined,
        authority,
      );
      return result;
    });
    if (outcome.status === "conflict") {
      observed = outcome.current;
      continue;
    }
    return shouldDelete;
  }
}
