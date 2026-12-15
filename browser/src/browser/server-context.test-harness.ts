/**
 * Test factories for Browser profile/runtime state and launched Chrome mocks.
 */
import type { ChildProcessWithoutNullStreams } from "node:child_process";
import { EventEmitter } from "node:events";
import type { RunningChrome } from "./chrome.js";
import type { ResolvedBrowserProfile } from "./config.js";
import type { BrowserServerState } from "./server-context.js";

/** Creates a resolved Browser profile for unit tests. */
export function makeBrowserProfile(
  overrides: Partial<ResolvedBrowserProfile> = {},
): ResolvedBrowserProfile {
  return {
    name: "jt",
    cdpUrl: "http://127.0.0.1:19800",
    cdpHost: "127.0.0.1",
    cdpIsLoopback: true,
    cdpPort: 19800,
    color: "#FF4500",
    driver: "jt",
    headless: false,
    attachOnly: false,
    ...overrides,
  };
}

/** Creates Browser server state around a test profile. */
export function makeBrowserServerState(params?: {
  profile?: ResolvedBrowserProfile;
  resolvedOverrides?: Partial<BrowserServerState["resolved"]>;
}): BrowserServerState {
  const profile = params?.profile ?? makeBrowserProfile();
  const resolvedBase: BrowserServerState["resolved"] = {
    enabled: true,
    controlPort: 18791,
    cdpProtocol: "http",
    cdpHost: profile.cdpHost,
    cdpIsLoopback: profile.cdpIsLoopback,
    cdpPortRangeStart: 18800,
    cdpPortRangeEnd: 18810,
    evaluateEnabled: false,
    remoteCdpTimeoutMs: 1500,
    remoteCdpHandshakeTimeoutMs: 3000,
    localLaunchTimeoutMs: 15_000,
    localCdpReadyTimeoutMs: 8_000,
    actionTimeoutMs: 60_000,
    extraArgs: [],
    color: profile.color,
    headless: true,
    noSandbox: false,
    attachOnly: false,
    ssrfPolicy: { allowPrivateNetwork: true },
    tabCleanup: {
      enabled: true,
      idleMinutes: 120,
      maxTabsPerSession: 8,
      sweepMinutes: 5,
    },
    defaultProfile: profile.name,
    profiles: {
      [profile.name]: profile,
    },
  };
  return {
    server: null as unknown as BrowserServerState["server"],
    port: 0,
    resolved: {
      ...resolvedBase,
      ...params?.resolvedOverrides,
      tabCleanup: params?.resolvedOverrides?.tabCleanup ?? resolvedBase.tabCleanup,
    },
    profiles: new Map(),
  };
}

/** Mocks a launched Chrome process with the supplied pid. */
export function mockLaunchedChrome(
  launchJtChrome: { mockResolvedValue: (value: RunningChrome) => unknown },
  pid: number,
) {
  const proc = new EventEmitter() as unknown as ChildProcessWithoutNullStreams;
  const running: RunningChrome = {
    pid,
    exe: { kind: "chromium", path: "/usr/bin/chromium" },
    userDataDir: "/tmp/openclaw-test",
    cdpPort: 19800,
    startedAt: Date.now(),
    proc,
  };
  launchJtChrome.mockResolvedValue(running);
  return running;
}
