/**
 * Periodic cleanup for browser tabs tracked to JT conversations.
 */
import { getRuntimeConfig } from "#host/runtime-config-snapshot";
import {
  resolveBrowserConfig,
  type ResolvedBrowserConfig,
  type ResolvedBrowserTabCleanupConfig,
} from "./config.js";
import { sweepTrackedBrowserTabs } from "./session-tab-registry.js";

const MIN_SWEEP_INTERVAL_MS = 60_000;

function minutesToMs(minutes: number): number {
  return Math.max(0, Math.floor(minutes * 60_000));
}

function resolveBrowserTabCleanupRuntimeConfig(): ResolvedBrowserTabCleanupConfig {
  const cfg = getRuntimeConfig();
  return resolveBrowserConfig(cfg.browser).tabCleanup;
}

/** Starts the recurring Browser tab cleanup timer and returns its disposer. */
export function startTrackedBrowserTabCleanupTimer(params: {
  getResolvedBrowserConfig?: () => ResolvedBrowserConfig | null;
  onWarn: (message: string) => void;
}): () => Promise<void> {
  let stopped = false;
  let timer: NodeJS.Timeout | null = null;
  let running: Promise<unknown> | null = null;

  const schedule = () => {
    if (stopped) {
      return;
    }
    let sweepMinutes = 5;
    try {
      sweepMinutes = resolveBrowserTabCleanupRuntimeConfig().sweepMinutes;
    } catch (err) {
      params.onWarn(`failed to resolve browser tab cleanup config: ${String(err)}`);
    }
    timer = setTimeout(run, Math.max(MIN_SWEEP_INTERVAL_MS, minutesToMs(sweepMinutes)));
    timer.unref?.();
  };

  const run = () => {
    if (stopped) {
      return;
    }
    running = (async () => {
      const cleanup = resolveBrowserTabCleanupRuntimeConfig();
      await sweepTrackedBrowserTabs({
        idleMs: cleanup.enabled ? minutesToMs(cleanup.idleMinutes) : undefined,
        maxTabsPerSession: cleanup.enabled ? cleanup.maxTabsPerSession : undefined,
        ordinaryCleanup: cleanup.enabled,
        ...params,
      });
    })()
      .catch((error: unknown) => {
        params.onWarn(`failed to sweep tracked browser tabs: ${String(error)}`);
      })
      .finally(() => {
        running = null;
        schedule();
      });
  };

  schedule();
  return async () => {
    stopped = true;
    if (timer) {
      clearTimeout(timer);
      timer = null;
    }
    await running?.catch(() => {});
  };
}
