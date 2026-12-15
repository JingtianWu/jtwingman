import "./server-context.chrome-test-harness.js";
import type { ServiceConfig } from "#host/config-contracts";
import { createDeferred } from "#host/extension-shared";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { isChromeReachable, launchJtChrome, stopJtChrome } from "./chrome.js";
import { resolveBrowserConfig } from "./config.js";
import { createBrowserRouteContext, type BrowserServerState } from "./server-context.js";
import { mockLaunchedChrome } from "./server-context.test-harness.js";

const config = vi.hoisted(() => ({ current: {} as ServiceConfig }));

vi.mock("./config-refresh-source.js", () => ({
  loadBrowserConfigForRuntimeRefresh: () => config.current,
}));

vi.mock("./pw-ai-module.js", () => ({
  getLoadedPwAiModule: () => null,
  getPwAiModule: async () => null,
}));

describe("browser inherited launch settings reload", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    vi.mocked(launchJtChrome).mockReset();
    config.current = {
      browser: {
        headless: true,
        defaultProfile: "jt",
        profiles: {
          jt: { cdpPort: 19800 },
          attached: { cdpPort: 18801, attachOnly: true },
          remote: { cdpUrl: "http://192.0.2.10:9222" },
        },
      },
    };
  });

  it("keeps restart-owned controls while refreshing launch and cleanup settings", async () => {
    config.current.browser = {
      ...config.current.browser,
      ssrfPolicy: { allowedHostnames: ["192.0.2.10"] },
    };
    const state: BrowserServerState = {
      server: null,
      port: 18791,
      resolved: resolveBrowserConfig(config.current.browser),
      profiles: new Map(),
    };
    const startup = state.resolved;
    const ctx = createBrowserRouteContext({ getState: () => state, refreshConfigFromDisk: true });
    vi.mocked(isChromeReachable).mockResolvedValue(true);
    await ctx.forProfile("remote").isHttpReachable();
    const startupProbePolicy = vi.mocked(isChromeReachable).mock.calls[0]?.[2];
    expect(startupProbePolicy).toMatchObject({ allowedHostnames: ["192.0.2.10"] });

    config.current.browser = {
      ...config.current.browser,
      noSandbox: true,
      enabled: false,
      evaluateEnabled: false,
      ssrfPolicy: { dangerouslyAllowPrivateNetwork: true },
      tabCleanup: { enabled: false },
    };
    await ctx.forProfile("remote").isHttpReachable();

    expect(vi.mocked(isChromeReachable).mock.lastCall?.[2]).toEqual(startupProbePolicy);
    expect(ctx.state().resolved).toMatchObject({
      noSandbox: true,
      enabled: startup.enabled,
      evaluateEnabled: startup.evaluateEnabled,
      tabCleanup: { enabled: false },
    });
  });

  it.each([
    { setting: "noSandbox", change: { noSandbox: true } },
    { setting: "extraArgs", change: { extraArgs: ["--disable-dev-shm-usage"] } },
  ])("relaunches only owned Chrome when $setting changes", async ({ change }) => {
    const state: BrowserServerState = {
      server: null,
      port: 18791,
      resolved: resolveBrowserConfig(config.current.browser),
      profiles: new Map(),
    };
    const ctx = createBrowserRouteContext({ getState: () => state, refreshConfigFromDisk: true });
    let managedReachable = false;
    vi.mocked(isChromeReachable).mockImplementation(async (url) =>
      url.includes(":19800") ? managedReachable : true,
    );
    vi.mocked(stopJtChrome).mockImplementation(async () => {
      managedReachable = false;
    });
    const original = mockLaunchedChrome(vi.mocked(launchJtChrome), 101);
    const replacement = mockLaunchedChrome(vi.mocked(launchJtChrome), 102);
    vi.mocked(launchJtChrome)
      .mockImplementationOnce(async () => {
        managedReachable = true;
        return original;
      })
      .mockImplementationOnce(async () => {
        managedReachable = true;
        return replacement;
      });
    const attached = ctx.forProfile("attached");
    const remote = ctx.forProfile("remote");
    await attached.ensureBrowserAvailable();
    await remote.ensureBrowserAvailable();
    await ctx.forProfile().ensureBrowserAvailable();

    config.current = { ...config.current, browser: { ...config.current.browser, ...change } };
    await ctx.forProfile().ensureBrowserAvailable();

    expect(stopJtChrome).toHaveBeenCalledExactlyOnceWith(original);
    expect(launchJtChrome).toHaveBeenCalledTimes(2);
    expect(vi.mocked(launchJtChrome).mock.calls[1]?.[0]).toMatchObject(change);
    expect(state.profiles.get("jt")?.running).toBe(replacement);
    await expect(attached.isReachable()).resolves.toBe(true);
    await expect(remote.isReachable()).resolves.toBe(true);
  });

  it.each([
    { setting: "noSandbox", change: { noSandbox: true } },
    { setting: "extraArgs", change: { extraArgs: ["--disable-dev-shm-usage"] } },
  ])("rejects a pending managed launch after $setting changes", async ({ change }) => {
    const state: BrowserServerState = {
      server: null,
      port: 18791,
      resolved: resolveBrowserConfig(config.current.browser),
      profiles: new Map(),
    };
    const ctx = createBrowserRouteContext({ getState: () => state, refreshConfigFromDisk: true });
    let managedReachable = false;
    vi.mocked(isChromeReachable).mockImplementation(async () => managedReachable);
    vi.mocked(stopJtChrome).mockImplementation(async () => {
      managedReachable = false;
    });
    const started = createDeferred<void>();
    const release = createDeferred<void>();
    const stale = mockLaunchedChrome(vi.mocked(launchJtChrome), 201);
    const replacement = mockLaunchedChrome(vi.mocked(launchJtChrome), 202);
    vi.mocked(launchJtChrome)
      .mockImplementationOnce(async () => {
        started.resolve();
        await release.promise;
        managedReachable = true;
        return stale;
      })
      .mockImplementationOnce(async () => {
        managedReachable = true;
        return replacement;
      });
    const initialStart = ctx.forProfile().ensureBrowserAvailable();
    const outcome = initialStart.then(
      () => null,
      (error: unknown) => error,
    );
    await started.promise;
    config.current = { ...config.current, browser: { ...config.current.browser, ...change } };
    const nextProfile = ctx.forProfile();
    release.resolve();

    expect(await outcome).toBeInstanceOf(Error);
    expect(state.profiles.get("jt")?.running).not.toBe(stale);
    await nextProfile.ensureBrowserAvailable();
    expect(stopJtChrome).toHaveBeenCalledExactlyOnceWith(stale);
    expect(vi.mocked(launchJtChrome).mock.calls[1]?.[0]).toMatchObject(change);
    expect(state.profiles.get("jt")?.running).toBe(replacement);
  });
});
