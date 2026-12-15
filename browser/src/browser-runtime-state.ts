// Browser runtime state shared across the service's modules.
import type { KeyedStore } from "#host/keyed-store";

export type BrowserSessionTabOperationKey = string | symbol;

export type BrowserSessionTabAuthority = {
  runtime?: BrowserStateRuntime;
  assertCurrent?: () => void;
};

export type BrowserStateRuntime = {
  sessionTabs: KeyedStore<unknown>;
  sessionTabInitialization?: Promise<void>;
  sessionTabOperations: Map<BrowserSessionTabOperationKey, Promise<void>>;
};

let browserStateRuntime: BrowserStateRuntime | null = null;

export function setBrowserStateRuntime(next: BrowserStateRuntime): void {
  browserStateRuntime = next;
}

export function getOptionalBrowserStateRuntime(): BrowserStateRuntime | null {
  return browserStateRuntime;
}

export function getBrowserStateRuntime(): BrowserStateRuntime {
  if (!browserStateRuntime) {
    throw new Error("Browser state runtime not initialized");
  }
  return browserStateRuntime;
}

export function captureBrowserSessionTabAuthority(
  authority: BrowserSessionTabAuthority = {},
): BrowserSessionTabAuthority {
  return {
    ...authority,
    runtime: authority.runtime ?? getOptionalBrowserStateRuntime() ?? undefined,
  };
}

export function isBrowserStateRuntimeCurrent(
  runtime: BrowserStateRuntime | undefined,
  isCurrent?: () => boolean,
): boolean {
  return (!runtime || getOptionalBrowserStateRuntime() === runtime) && isCurrent?.() !== false;
}

export async function readCurrentBrowserState<T>(
  runtime: BrowserStateRuntime | undefined,
  read: () => Promise<T>,
  isCurrent?: () => boolean,
): Promise<T | undefined> {
  if (!isBrowserStateRuntimeCurrent(runtime, isCurrent)) {
    return undefined;
  }
  try {
    const value = await read();
    return isBrowserStateRuntimeCurrent(runtime, isCurrent) ? value : undefined;
  } catch (error) {
    // Revoked preparation is discarded; accepted closes and writes still settle.
    if (!isBrowserStateRuntimeCurrent(runtime, isCurrent)) {
      return undefined;
    }
    throw error;
  }
}
