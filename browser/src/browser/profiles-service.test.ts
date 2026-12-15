// Browser tests cover profiles service plugin behavior.
import fs from "node:fs";
import path from "node:path";
import { expectDefined } from "#host/packages/normalization-core/src/expect";
import type { BrowserProfileConfig, ServiceConfig } from "#host/config-contracts";
import { getRuntimeConfig } from "#host/runtime-config-snapshot";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { useAutoCleanupTempDirTracker } from "../../test-support.js";
import { resolveJtUserDataDir } from "./chrome.js";
import type { BrowserRouteContext, BrowserServerState } from "./server-context.js";
import {
  enqueueProfileStart,
  getProfileLifecycle,
  getOrCreateProfileRuntime,
  registerProfileHandle,
} from "./server-context.lifecycle.js";
import { movePathToTrash } from "./trash.js";

const tempDirs = useAutoCleanupTempDirTracker(afterEach);

const configMocks = vi.hoisted(() => ({
  getRuntimeConfig: vi.fn<() => ServiceConfig>(),
  getRuntimeConfigSourceSnapshot: vi.fn<() => ServiceConfig | null>(() => null),
  writeConfigFile: vi.fn<(cfg: ServiceConfig) => Promise<void>>(async (_cfg) => {}),
  mutateConfigFile: vi.fn(
    async (params: {
      mutate: (
        draft: ServiceConfig,
        context: {
          snapshot: {
            path: string;
            runtimeConfig: ServiceConfig;
            sourceConfig: ServiceConfig;
          };
        },
      ) => unknown;
    }) => {
      const currentConfig = structuredClone(configMocks.getRuntimeConfig());
      const draft = structuredClone(currentConfig);
      const result = await params.mutate(draft, {
        snapshot: {
          path: "/tmp/openclaw.json",
          runtimeConfig: currentConfig,
          sourceConfig: currentConfig,
        },
      });
      await configMocks.writeConfigFile(draft);
      return {
        path: "/tmp/openclaw.json",
        previousHash: "test-hash",
        persistedHash: "test-hash",
        snapshot: { path: "/tmp/openclaw.json" },
        nextConfig: draft,
        result,
        attempts: 1,
        afterWrite: { mode: "auto" },
        followUp: { action: "none" },
      };
    },
  ),
}));
const writeConfigFile = configMocks.writeConfigFile;
const lifecycleMocks = vi.hoisted(() => ({
  closeChromeMcpSession: vi.fn(async () => false),
  stopJtChrome: vi.fn(async () => {}),
  stopOwnedJtChrome: vi.fn<typeof import("./chrome.js").stopOwnedJtChrome>(),
}));

vi.mock("#host/config-mutation", async (importOriginal) => {
  return {
    ...(await importOriginal<typeof import("#host/config-mutation")>()),
    replaceConfigFile: vi.fn(async ({ nextConfig }: { nextConfig: ServiceConfig }) => {
      await configMocks.writeConfigFile(nextConfig);
    }),
    mutateConfigFile: configMocks.mutateConfigFile,
  };
});

vi.mock("#host/runtime-config-snapshot", async (importOriginal) => {
  return {
    ...(await importOriginal<typeof import("#host/runtime-config-snapshot")>()),
    getRuntimeConfig: configMocks.getRuntimeConfig,
    getRuntimeConfigSourceSnapshot: configMocks.getRuntimeConfigSourceSnapshot,
  };
});

vi.mock("./trash.js", () => ({
  movePathToTrash: vi.fn(async (targetPath: string) => targetPath),
}));

vi.mock("./chrome-mcp.runtime.js", () => ({
  getChromeMcpModule: async () => ({
    closeChromeMcpSession: lifecycleMocks.closeChromeMcpSession,
  }),
}));

vi.mock("./pw-ai-module.js", () => ({
  getLoadedPwAiModule: () => null,
  getPwAiModule: async () => null,
}));

vi.mock("./chrome.js", () => ({
  resolveJtUserDataDir: vi.fn(() => "/tmp/openclaw-test/openclaw/user-data"),
  stopJtChrome: lifecycleMocks.stopJtChrome,
  stopOwnedJtChrome: lifecycleMocks.stopOwnedJtChrome,
}));

const [{ resolveBrowserConfig, resolveProfile }, { createBrowserProfilesService }] =
  await Promise.all([import("./config.js"), import("./profiles-service.js")]);
const { setDefaultBrowserProfile } = await import("./config-mutations.js");

function createCtx(resolved: BrowserServerState["resolved"]) {
  const state: BrowserServerState = {
    server: null as unknown as BrowserServerState["server"],
    port: 0,
    resolved,
    profiles: new Map(),
  };

  const ctx = {
    state: () => state,
    listProfiles: vi.fn(async () => []),
    forProfile: vi.fn(() => ({
      stopRunningBrowser: vi.fn(async () => ({ stopped: true })),
    })),
  } as unknown as BrowserRouteContext;

  return { state, ctx };
}

function deferred() {
  let resolve!: () => void;
  const promise = new Promise<void>((done) => {
    resolve = done;
  });
  return { promise, resolve };
}

async function createWorkProfileWithConfig(params: {
  resolved: BrowserServerState["resolved"];
  browserConfig: Record<string, unknown>;
}) {
  const { ctx, state } = createCtx(params.resolved);
  vi.mocked(getRuntimeConfig).mockReturnValue({ browser: params.browserConfig });
  const service = createBrowserProfilesService(ctx);
  const result = await service.createProfile({ name: "work" });
  return { result, state };
}

function writtenBrowserConfig(): Record<string, unknown> {
  const [call] = writeConfigFile.mock.calls;
  if (!call) {
    throw new Error("Expected written browser config call");
  }
  const [cfg] = call as [{ browser?: Record<string, unknown> }];
  if (!cfg?.browser) {
    throw new Error("Expected written browser config");
  }
  return cfg.browser;
}

const OPENCLAW_PROFILE = { cdpPort: 19800 } as const;

function createDeletionFixture(params: {
  name?: string;
  resolvedProfile: BrowserProfileConfig;
  persistedProfile?: BrowserProfileConfig;
}) {
  const name = params.name ?? "work";
  const resolved = resolveBrowserConfig({ profiles: { [name]: params.resolvedProfile } });
  const { ctx, state } = createCtx(resolved);
  vi.mocked(getRuntimeConfig).mockReturnValue({
    browser: {
      defaultProfile: "jt",
      profiles: {
        openclaw: OPENCLAW_PROFILE,
        [name]: params.persistedProfile ?? params.resolvedProfile,
      },
    },
  });
  return { ctx, state, service: createBrowserProfilesService(ctx) };
}

describe("BrowserProfilesService", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    configMocks.getRuntimeConfigSourceSnapshot.mockReset().mockReturnValue(null);
    configMocks.writeConfigFile.mockReset().mockResolvedValue(undefined);
    lifecycleMocks.closeChromeMcpSession.mockReset().mockResolvedValue(false);
    lifecycleMocks.stopJtChrome.mockReset().mockResolvedValue(undefined);
    lifecycleMocks.stopOwnedJtChrome.mockReset().mockResolvedValue({ status: "not-running" });
    vi.mocked(resolveJtUserDataDir)
      .mockReset()
      .mockReturnValue("/tmp/openclaw-test/openclaw/user-data");
    vi.mocked(movePathToTrash)
      .mockReset()
      .mockImplementation(async (targetPath) => targetPath);
  });

  it("allocates next local port for new profiles", async () => {
    const { result, state } = await createWorkProfileWithConfig({
      resolved: resolveBrowserConfig({}),
      browserConfig: { profiles: {} },
    });

    expect(result.cdpPort).toBe(19801);
    expect(result.isRemote).toBe(false);
    expect(state.resolved.profiles.work?.cdpPort).toBe(19801);
    expect(writeConfigFile).toHaveBeenCalled();
  });

  it("round-trips prototype-like profile names as own entries", async () => {
    for (const profileName of ["constructor", "prototype"] as const) {
      writeConfigFile.mockClear();
      const resolved = resolveBrowserConfig({});
      const { ctx, state } = createCtx(resolved);
      vi.mocked(getRuntimeConfig).mockReturnValue({ browser: { profiles: {} } });

      const service = createBrowserProfilesService(ctx);
      const result = await service.createProfile({ name: profileName });

      expect(result.profile).toBe(profileName);
      expect(Object.hasOwn(state.resolved.profiles, profileName)).toBe(true);
      const createdProfiles = writtenBrowserConfig().profiles as Record<
        string,
        { cdpPort?: number; color: string }
      >;
      expect(Object.hasOwn(createdProfiles, profileName)).toBe(true);

      writeConfigFile.mockClear();
      const createdProfile = expectDefined(createdProfiles[profileName], "created browser profile");
      vi.mocked(getRuntimeConfig).mockReturnValue({
        browser: {
          defaultProfile: "jt",
          profiles: { [profileName]: createdProfile },
        },
      });
      await service.deleteProfile(profileName);

      const deletedProfiles = writtenBrowserConfig().profiles as Record<
        string,
        { cdpPort?: number; color: string }
      >;
      expect(Object.hasOwn(deletedProfiles, profileName)).toBe(false);
      expect(Object.hasOwn(state.resolved.profiles, profileName)).toBe(false);
      expect(resolveProfile(resolveBrowserConfig({ profiles: deletedProfiles }), profileName)).toBe(
        null,
      );
    }
  });

  it("persists an existing managed profile as the browser default", async () => {
    vi.mocked(getRuntimeConfig).mockReturnValue({
      browser: {
        profiles: {
          imported: { cdpPort: 19801 },
        },
      },
    });

    await setDefaultBrowserProfile("imported");

    expect(writtenBrowserConfig().defaultProfile).toBe("imported");
  });

  it("falls back to derived CDP range when resolved CDP range is missing", async () => {
    const base = resolveBrowserConfig({});
    const baseWithoutRange = { ...base } as {
      [key: string]: unknown;
      cdpPortRangeStart?: unknown;
      cdpPortRangeEnd?: unknown;
    };
    delete baseWithoutRange.cdpPortRangeStart;
    delete baseWithoutRange.cdpPortRangeEnd;
    const resolved = {
      ...baseWithoutRange,
      controlPort: 30000,
    } as BrowserServerState["resolved"];
    const { result, state } = await createWorkProfileWithConfig({
      resolved,
      browserConfig: { profiles: {} },
    });

    expect(result.cdpPort).toBe(30009);
    expect(state.resolved.profiles.work?.cdpPort).toBe(30009);
    expect(writeConfigFile).toHaveBeenCalled();
  });

  it("allocates local ports from the rebased config snapshot", async () => {
    const resolved = resolveBrowserConfig({});
    const { ctx, state } = createCtx(resolved);
    vi.mocked(getRuntimeConfig)
      .mockReturnValueOnce({ browser: { profiles: {} } })
      .mockReturnValue({
        browser: {
          profiles: {
            other: { cdpPort: 19801 },
          },
        },
      });

    const service = createBrowserProfilesService(ctx);
    const result = await service.createProfile({ name: "work" });

    expect(result.cdpPort).toBe(19802);
    expect(state.resolved.profiles.work?.cdpPort).toBe(19802);
    const profiles = writtenBrowserConfig().profiles as Record<string, { cdpPort?: number }>;
    expect(profiles.other?.cdpPort).toBe(19801);
    expect(profiles.work?.cdpPort).toBe(19802);
  });

  it("allocates local ports from the rebased CDP range end", async () => {
    const resolved = resolveBrowserConfig({});
    const { ctx, state } = createCtx(resolved);
    vi.mocked(getRuntimeConfig)
      .mockReturnValueOnce({
        browser: {
          profiles: {},
        },
      } as ServiceConfig)
      .mockReturnValue({
        browser: {
          cdpPortRangeEnd: 19801,
          profiles: {},
        },
      } as unknown as ServiceConfig);

    const service = createBrowserProfilesService(ctx);
    const result = await service.createProfile({ name: "work" });

    expect(result.cdpPort).toBe(19801);
    expect(state.resolved.profiles.work?.cdpPort).toBe(19801);
    const profiles = writtenBrowserConfig().profiles as Record<string, { cdpPort?: number }>;
    expect(profiles.work?.cdpPort).toBe(19801);
  });

  it("redacts CDP credentials from create responses while preserving profile auth", async () => {
    const resolved = resolveBrowserConfig({
      ssrfPolicy: { dangerouslyAllowPrivateNetwork: true },
    });
    const { ctx } = createCtx(resolved);
    const cdpUrl = "http://browser-user:browser-password@127.0.0.1:9222/?token=browser-token";

    vi.mocked(getRuntimeConfig).mockReturnValue({ browser: { profiles: {} } });

    const service = createBrowserProfilesService(ctx);
    const result = await service.createProfile({ name: "remote", cdpUrl });

    expect(result.cdpUrl).toBe("http://127.0.0.1:9222/?token=***");
    expect(result.cdpUrl).not.toContain("browser-user");
    expect(result.cdpUrl).not.toContain("browser-password");
    expect(result.cdpUrl).not.toContain("browser-token");
    const profiles = writtenBrowserConfig().profiles as Record<string, { cdpUrl?: string }>;
    expect(profiles.remote?.cdpUrl).toBe(cdpUrl);
  });

  it("rejects private-network cdpUrl before creating an existing-session profile", async () => {
    const strictConfig = { ssrfPolicy: { dangerouslyAllowPrivateNetwork: false } };
    const { ctx } = createCtx(resolveBrowserConfig(strictConfig));
    vi.mocked(getRuntimeConfig).mockReturnValue({ browser: { ...strictConfig, profiles: {} } });

    await expect(
      createBrowserProfilesService(ctx).createProfile({
        name: "chrome-live",
        driver: "existing-session",
        cdpUrl: "http://10.0.0.42:9222",
      }),
    ).rejects.toThrow(/private\/internal\/special-use ip address/i);
    expect(writeConfigFile).not.toHaveBeenCalled();
  });

  it.each([
    ["creates existing-session profiles as attach-only local entries", undefined, null],
    [
      "accepts driver=existing-session with cdpUrl",
      "http://127.0.0.1:9222/",
      "http://127.0.0.1:9222",
    ],
  ] as Array<[string, string | undefined, string | null]>)(
    "%s",
    async (_name, cdpUrl, expectedCdpUrl) => {
      const { ctx, state } = createCtx(resolveBrowserConfig({}));
      vi.mocked(getRuntimeConfig).mockReturnValue({ browser: { profiles: {} } });

      const result = await createBrowserProfilesService(ctx).createProfile({
        name: "chrome-live",
        driver: "existing-session",
        cdpUrl,
      });
      expect(result).toMatchObject({
        transport: "chrome-mcp",
        cdpPort: null,
        cdpUrl: expectedCdpUrl,
        userDataDir: null,
        isRemote: false,
      });
      const expectedProfile = {
        driver: "existing-session",
        attachOnly: true,
        ...(expectedCdpUrl ? { cdpUrl: expectedCdpUrl } : {}),
      };
      expect(state.resolved.profiles["chrome-live"]).toMatchObject(expectedProfile);
      const profiles = writtenBrowserConfig().profiles as Record<string, BrowserProfileConfig>;
      expect(profiles["chrome-live"]).toMatchObject(expectedProfile);
    },
  );

  it.each([
    [
      "deletes remote profiles without stopping or removing local data",
      "remote",
      { cdpUrl: "http://10.0.0.42:9222" },
      undefined,
    ],
    [
      "deletes existing-session profiles without touching local browser data",
      "chrome-live",
      {
        cdpPort: 19801,
        driver: "existing-session",
        attachOnly: true,
      },
      undefined,
    ],
    [
      "deletes attach-only JT profiles without touching local browser data",
      "work",
      { cdpPort: 19801 },
      { cdpPort: 19801, driver: "jt", attachOnly: true },
    ],
  ] as Array<[string, string, BrowserProfileConfig, BrowserProfileConfig | undefined]>)(
    "%s",
    async (_name, profileName, resolvedProfile, persistedProfile) => {
      const { ctx, service } = createDeletionFixture({
        name: profileName,
        resolvedProfile,
        persistedProfile,
      });
      const result = await service.deleteProfile(profileName);

      expect(result.deleted).toBe(false);
      expect(ctx.forProfile).not.toHaveBeenCalled();
      expect(resolveJtUserDataDir).not.toHaveBeenCalled();
      expect(movePathToTrash).not.toHaveBeenCalled();
    },
  );

  it("rejects deletion when the profile became default before persistence", async () => {
    const resolved = resolveBrowserConfig({
      profiles: {
        work: { cdpUrl: "http://10.0.0.42:9222" },
      },
    });
    const { ctx, state } = createCtx(resolved);

    vi.mocked(getRuntimeConfig)
      .mockReturnValueOnce({
        browser: {
          defaultProfile: "jt",
          profiles: {
            jt: { cdpPort: 19800 },
            work: { cdpUrl: "http://10.0.0.42:9222" },
          },
        },
      })
      .mockReturnValue({
        browser: {
          defaultProfile: "work",
          profiles: {
            jt: { cdpPort: 19800 },
            work: { cdpUrl: "http://10.0.0.42:9222" },
          },
        },
      });

    const service = createBrowserProfilesService(ctx);
    await expect(service.deleteProfile("work")).rejects.toThrow(
      'cannot delete the default profile "work"',
    );

    expect(writeConfigFile).not.toHaveBeenCalled();
    expect(state.resolved.profiles).toHaveProperty("work");
    expect(state.profiles.has("work")).toBe(true);
    expect(ctx.forProfile).not.toHaveBeenCalled();
    expect(movePathToTrash).not.toHaveBeenCalled();
  });

  it("deletes local profiles and moves data to Trash", async () => {
    const { service } = createDeletionFixture({
      resolvedProfile: { cdpPort: 19801 },
    });
    const tempDir = tempDirs.make("openclaw-profile-");
    const userDataDir = path.join(tempDir, "work", "user-data");
    fs.mkdirSync(path.dirname(userDataDir), { recursive: true });
    vi.mocked(resolveJtUserDataDir).mockReturnValue(userDataDir);

    const order: string[] = [];
    lifecycleMocks.stopOwnedJtChrome.mockImplementationOnce(async () => {
      order.push("stop");
      return { status: "stopped" };
    });
    configMocks.writeConfigFile.mockImplementationOnce(async () => {
      order.push("config");
    });
    vi.mocked(movePathToTrash).mockImplementationOnce(async (targetPath) => {
      order.push("trash");
      return targetPath;
    });

    const result = await service.deleteProfile("work");

    expect(result.deleted).toBe(true);
    expect(order).toEqual(["stop", "config", "trash"]);
    expect(movePathToTrash).toHaveBeenCalledWith(path.dirname(userDataDir));
  });

  it("preserves profile config and data when a live browser cannot be safely stopped", async () => {
    const { service, state } = createDeletionFixture({
      resolvedProfile: { cdpPort: 19801 },
    });
    lifecycleMocks.stopOwnedJtChrome.mockResolvedValueOnce({
      status: "unverified",
      reason: "managed process identity changed",
    });

    await expect(service.deleteProfile("work")).rejects.toThrow("managed process identity changed");

    expect(writeConfigFile).not.toHaveBeenCalled();
    expect(movePathToTrash).not.toHaveBeenCalled();
    expect(state.resolved.profiles).toHaveProperty("work");

    await expect(service.deleteProfile("work")).resolves.toMatchObject({ ok: true });
    expect(writeConfigFile).toHaveBeenCalledOnce();
  });

  it("keeps local data and reports deleted=false when Trash rejects", async () => {
    const { service, state } = createDeletionFixture({
      resolvedProfile: { cdpPort: 19801 },
    });
    const tempDir = tempDirs.make("openclaw-trash-failure-");
    const userDataDir = path.join(tempDir, "work", "user-data");
    fs.mkdirSync(path.dirname(userDataDir), { recursive: true });
    vi.mocked(resolveJtUserDataDir).mockReturnValue(userDataDir);
    vi.mocked(movePathToTrash).mockRejectedValueOnce(new Error("Trash unavailable"));

    const result = await service.deleteProfile("work");

    expect(result.deleted).toBe(false);
    expect(state.resolved.profiles).not.toHaveProperty("work");
    expect(state.profiles.has("work")).toBe(false);
    expect(fs.existsSync(path.dirname(userDataDir))).toBe(true);
  });

  it("cleans a pending managed start before persisting deletion", async () => {
    const { service, state } = createDeletionFixture({
      resolvedProfile: { cdpPort: 19801 },
    });
    const profile = resolveProfile(state.resolved, "work");
    if (!profile) {
      throw new Error("Expected work profile");
    }
    const runtime = getOrCreateProfileRuntime(state, profile);
    const tempDir = tempDirs.make("openclaw-delete-race-");
    const userDataDir = path.join(tempDir, "work", "user-data");
    fs.mkdirSync(userDataDir, { recursive: true });
    vi.mocked(resolveJtUserDataDir).mockReturnValue(userDataDir);
    const launch = deferred();
    const entered = deferred();
    const running = {
      pid: 42,
      exe: { kind: "chromium", path: "/usr/bin/chromium" },
      userDataDir,
      cdpPort: 19801,
      startedAt: Date.now(),
      proc: { on: vi.fn(), exitCode: null, signalCode: null },
    } as unknown as import("./chrome.js").RunningChrome;
    const starting = enqueueProfileStart({
      state,
      runtime,
      configRevision: 0,
      key: "default",
      run: async () => {
        entered.resolve();
        await launch.promise;
        registerProfileHandle(runtime, running);
        runtime.running = running;
      },
    });
    const startExpectation = expect(starting).rejects.toThrow(/deletion|lifecycle changed/i);
    await entered.promise;
    const order: string[] = [];
    lifecycleMocks.stopJtChrome.mockImplementationOnce(async () => {
      order.push("stop");
    });
    configMocks.writeConfigFile.mockImplementationOnce(async () => {
      order.push("config");
    });
    vi.mocked(movePathToTrash).mockImplementationOnce(async (targetPath) => {
      order.push("trash");
      return targetPath;
    });

    const deleting = service.deleteProfile("work");
    launch.resolve();
    await Promise.all([startExpectation, deleting]);

    expect(order).toEqual(["stop", "config", "trash"]);
    expect(state.profiles.has("work")).toBe(false);
  });

  it("rolls back a delete tombstone when config persistence fails after cleanup", async () => {
    const { service, state } = createDeletionFixture({
      resolvedProfile: { cdpPort: 19801 },
    });
    const profile = resolveProfile(state.resolved, "work");
    if (!profile) {
      throw new Error("Expected work profile");
    }
    const runtime = getOrCreateProfileRuntime(state, profile);
    configMocks.writeConfigFile.mockRejectedValueOnce(new Error("config write failed"));

    await expect(service.deleteProfile("work")).rejects.toThrow("config write failed");

    expect(getProfileLifecycle(runtime).terminal).toBeNull();
    expect(getProfileLifecycle(runtime).blockedReason).toBeNull();
    expect(state.resolved.profiles.work).toEqual({ cdpPort: 19801 });
    expect(movePathToTrash).not.toHaveBeenCalled();
    await expect(
      enqueueProfileStart({
        state,
        runtime,
        configRevision: getProfileLifecycle(runtime).configRevision,
        key: "default",
        run: async () => {},
      }),
    ).resolves.toBeUndefined();
  });

  it("preserves a same-name replacement config that appears during lifecycle drain", async () => {
    const originalProfile = { cdpPort: 19801 };
    let currentConfig: ServiceConfig = {
      browser: {
        defaultProfile: "jt",
        profiles: {
          jt: { cdpPort: 19800 },
          work: originalProfile,
        },
      },
    };
    vi.mocked(getRuntimeConfig).mockImplementation(() => currentConfig);
    const resolved = resolveBrowserConfig({ profiles: { work: originalProfile } });
    const { ctx, state } = createCtx(resolved);
    const profile = resolveProfile(resolved, "work");
    if (!profile) {
      throw new Error("Expected work profile");
    }
    const runtime = getOrCreateProfileRuntime(state, profile);
    const entered = deferred();
    const release = deferred();
    const starting = enqueueProfileStart({
      state,
      runtime,
      configRevision: 0,
      key: "default",
      run: async (signal) => {
        entered.resolve();
        await release.promise;
        signal.throwIfAborted();
      },
    });
    const startExpectation = expect(starting).rejects.toThrow(/deletion|lifecycle changed/i);
    await entered.promise;

    const deleting = createBrowserProfilesService(ctx).deleteProfile("work");
    const deleteExpectation = expect(deleting).rejects.toThrow(
      'profile "work" changed while deletion was pending; retry the delete request',
    );
    currentConfig = {
      browser: {
        defaultProfile: "jt",
        profiles: {
          jt: { cdpPort: 19800 },
          work: { cdpPort: 19802 },
        },
      },
    };
    release.resolve();

    await Promise.all([startExpectation, deleteExpectation]);
    expect(writeConfigFile).not.toHaveBeenCalled();
    expect(movePathToTrash).not.toHaveBeenCalled();
    expect(state.profiles.get("work")).toBe(runtime);
    expect(getProfileLifecycle(runtime).terminal).toBeNull();
    expect(getProfileLifecycle(runtime).blockedReason).toBeNull();
    await expect(
      enqueueProfileStart({
        state,
        runtime,
        configRevision: getProfileLifecycle(runtime).configRevision,
        key: "after-drift",
        run: async () => {},
      }),
    ).resolves.toBeUndefined();
  });
});
