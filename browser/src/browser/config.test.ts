// Browser tests cover config plugin behavior.
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import type { BrowserConfig, BrowserProfileConfig } from "#host/config-contracts";
import { withEnv, withTempDir } from "../../test-support.js";
import { resolveUserPath } from "#host/text-utility-runtime";
import { describe, expect, it, vi } from "vitest";
import {
  isLocalManagedProfile,
  resolveBrowserConfig,
  resolveManagedBrowserHeadlessMode,
  resolveProfile,
} from "./config.js";
import { getBrowserProfileCapabilities } from "./profile-capabilities.js";

const BROWSER_HEADLESS_ENV_KEY = "JT_BROWSER_HEADLESS";

function resolveRequiredProfile(config: BrowserConfig, profileName: string) {
  const profile = resolveProfile(resolveBrowserConfig(config), profileName);
  if (!profile) {
    throw new Error(`Expected resolved browser profile ${profileName}`);
  }
  return profile;
}

function withProfile(
  name: string,
  profile: BrowserProfileConfig,
  root: Omit<BrowserConfig, "profiles"> = {},
): BrowserConfig {
  return { ...root, profiles: { [name]: { ...profile } } };
}

describe("browser config", () => {
  it.each(["chromium", "lightpanda"] as const)(
    "rejects Lightpanda endpoint aliases in unvalidated runtime config (%s)",
    (engine) => {
      expect(() =>
        resolveBrowserConfig({
          profiles: {
            lightweight: {
              engine: "lightpanda",
              cdpUrl: "ws://127.0.0.1:9222/",
              attachOnly: true,
            },
            alias: { engine, cdpUrl: "ws://127.0.0.1:9222", attachOnly: true },
          },
        }),
      ).toThrow(/dedicated CDP endpoint/);
    },
  );

  it.each(["ws://127.0.0.1:9222/", "ws://lightpanda:9222/", "wss://browser.example/cdp"])(
    "resolves Lightpanda as a persistent, externally owned semantic browser: %s",
    (cdpUrl) => {
      const profile = resolveRequiredProfile(
        withProfile(
          "lightweight",
          { engine: "lightpanda", cdpUrl, attachOnly: true },
          { headless: false, executablePath: "/usr/bin/chromium", attachOnly: false },
        ),
        "lightweight",
      );
      expect(profile).toMatchObject({
        engine: "lightpanda",
        cdpUrl,
        attachOnly: true,
        headless: true,
        driver: "jt",
      });
      expect(profile.executablePath).toBeUndefined();
      expect(isLocalManagedProfile(profile)).toBe(false);
      expect(getBrowserProfileCapabilities(profile)).toMatchObject({
        mode: "lightweight-cdp",
        browserFilesystemLocal: false,
        usesPersistentPlaywright: true,
        supportsJsonTabEndpoints: false,
        supportsPerTabWs: false,
        supportsMultipleTabs: false,
        supportsPageText: true,
        supportsScreenshots: false,
        supportsVisualActions: false,
        supportsDownloads: false,
        supportsPdf: false,
        supportsUploads: false,
        supportsDialogs: false,
        supportsStorage: false,
        supportsConsole: false,
        supportsBatchActions: false,
        supportsRequests: false,
        supportsErrors: false,
        supportsEmulation: false,
      });
    },
  );

  it.each<Partial<BrowserProfileConfig>>([
    { cdpUrl: undefined },
    { cdpUrl: "http://127.0.0.1:9222" },
    { cdpUrl: "not-a-url" },
    { attachOnly: undefined },
    { attachOnly: false },
    { driver: "existing-session" },
    { cdpPort: 9222 },
    { userDataDir: "/tmp/chrome-profile" },
    { mcpCommand: "chrome-devtools-mcp" },
    { mcpArgs: [] },
    { executablePath: "/usr/bin/chromium" },
    { headless: false },
  ])("rejects incompatible Lightpanda runtime config without schema validation: %j", (invalid) => {
    expect(() =>
      resolveRequiredProfile(
        withProfile("lightweight", {
          engine: "lightpanda",
          cdpUrl: "ws://127.0.0.1:9222/",
          attachOnly: true,
          ...invalid,
        }),
        "lightweight",
      ),
    ).toThrow(/Lightpanda/);
  });

  it("fills defaults without changing caller-owned profiles or prototype-like names", () => {
    const selected = Object.freeze({ driver: "existing-session" as const, attachOnly: true });
    const profiles = Object.freeze({
      ["__proto__"]: Object.freeze({ cdpPort: 18802 }),
      constructor: Object.freeze({ cdpPort: 18803 }),
      user: selected,
    });
    const resolved = resolveBrowserConfig(
      Object.freeze({ profiles, defaultProfile: "user", cdpUrl: "http://127.0.0.1:9222/" }),
    );

    expect(Object.keys(profiles)).toEqual(["__proto__", "constructor", "user"]);
    expect(selected).not.toHaveProperty("cdpUrl");
    expect(Object.keys(resolved.profiles)).toEqual(["__proto__", "constructor", "user", "jt"]);
    expect(Object.getPrototypeOf(resolved.profiles)).toBe(Object.prototype);
    expect(resolveProfile(resolved, "__proto__")?.cdpPort).toBe(18802);
    expect(resolveProfile(resolved, "constructor")?.cdpPort).toBe(18803);
    expect(resolveProfile(resolved, "user")?.cdpUrl).toBe("http://127.0.0.1:9222");
  });

  it("defaults to enabled with loopback defaults and JT's orange profile color", () => {
    const resolved = resolveBrowserConfig(undefined);
    expect(resolved.enabled).toBe(true);
    expect(resolved.controlPort).toBe(19791);
    expect(resolved.color).toBe("#FF4500");
    expect(resolved.cdpHost).toBe("127.0.0.1");
    expect(resolved.cdpProtocol).toBe("http");
    const profile = resolveProfile(resolved, resolved.defaultProfile);
    expect(profile?.name).toBe("jt");
    expect(profile?.driver).toBe("jt");
    expect(profile?.engine).toBe("chromium");
    expect(profile?.cdpPort).toBe(19800);
    expect(profile?.cdpUrl).toBe("http://127.0.0.1:19800");

    const user = resolveProfile(resolved, "user");
    expect(user?.driver).toBe("existing-session");
    expect(user?.cdpPort).toBe(0);
    expect(user?.cdpUrl).toBe("");
    expect(user?.userDataDir).toBeUndefined();
    expect(resolved.remoteCdpTimeoutMs).toBe(1500);
    expect(resolved.remoteCdpHandshakeTimeoutMs).toBe(3000);
    expect(resolved.actionTimeoutMs).toBe(60_000);
    expect(resolved.tabCleanup).toEqual({
      enabled: true,
      idleMinutes: 120,
      maxTabsPerSession: 8,
      sweepMinutes: 5,
    });
  });
  it("keeps literal $ patterns in home when expanding a tilde executable path", () => {
    const spy = vi.spyOn(os, "homedir").mockReturnValue("/home/$&user");
    try {
      expect(resolveBrowserConfig({ executablePath: "~/chrome-bin" }).executablePath).toBe(
        path.resolve("/home/$&user/chrome-bin"),
      );
    } finally {
      spy.mockRestore();
    }
  });
  it("derives default ports from JT_BROWSER_CONTROL_PORT when set", () => {
    withEnv({ JT_BROWSER_CONTROL_PORT: "19001" }, () => {
      const resolved = resolveBrowserConfig(undefined);
      expect(resolved.controlPort).toBe(19001);

      const jt = resolveProfile(resolved, "jt");
      expect(jt?.cdpPort).toBe(19010);
      expect(jt?.cdpUrl).toBe("http://127.0.0.1:19010");
    });
  });
  it("ignores an invalid JT_BROWSER_CONTROL_PORT", () => {
    withEnv({ JT_BROWSER_CONTROL_PORT: "70000" }, () => {
      expect(resolveBrowserConfig(undefined).controlPort).toBe(19791);
    });
  });
  it.each([
    {
      name: "expands tilde-prefixed executablePath with the OS home directory",
      input: " ~/.local/bin/chromium ",
      expected: path.resolve(os.homedir(), ".local/bin/chromium"),
    },
    {
      name: "normalizes blank executablePath to undefined",
      input: "   ",
      expected: undefined,
    },
    {
      name: "expands a bare ~ executablePath to the OS home directory",
      input: "~",
      expected: path.resolve(os.homedir()),
    },
    {
      name: "does not expand executablePath values where ~ is not the home prefix",
      input: " /opt/~chromium/chrome ",
      expected: "/opt/~chromium/chrome",
    },
  ])("$name", ({ input, expected }) => {
    expect(resolveBrowserConfig({ executablePath: input }).executablePath).toBe(expected);
  });

  // Windows-only: on POSIX path.resolve treats `\` as a literal character,
  // so "~\foo" cannot resolve to "$HOME/foo". The helper's regex still matches
  // a leading `~\` on every platform; we only assert the resolved form where
  // the OS path module agrees.
  (process.platform === "win32" ? it : it.skip)(
    "expands a Windows-style ~\\ executablePath to the OS home directory",
    () => {
      const resolved = resolveBrowserConfig({
        executablePath: "~\\AppData\\Local\\Chromium\\chrome.exe",
      });

      expect(resolved.executablePath).toBe(
        path.resolve(os.homedir(), "AppData/Local/Chromium/chrome.exe"),
      );
    },
  );

  it("supports explicit CDP URLs for the default profile", () => {
    const resolved = resolveBrowserConfig({
      cdpUrl: "http://example.com:9222",
    });
    const profile = resolveProfile(resolved, "jt");
    expect(profile?.cdpPort).toBe(9222);
    expect(profile?.cdpUrl).toBe("http://example.com:9222");
    expect(profile?.cdpIsLoopback).toBe(false);
  });

  it("uses profile cdpUrl when provided", () => {
    const resolved = resolveBrowserConfig({
      profiles: {
        remote: { cdpUrl: "http://10.0.0.42:9222" },
      },
    });

    const remote = resolveProfile(resolved, "remote");
    expect(remote?.cdpUrl).toBe("http://10.0.0.42:9222");
    expect(remote?.cdpHost).toBe("10.0.0.42");
    expect(remote?.cdpIsLoopback).toBe(false);
  });

  it.each([
    {
      name: "inherits attachOnly from global browser config when profile override is not set",
      root: { attachOnly: true },
      profile: {},
      expected: { attachOnly: true },
    },
    {
      name: "allows profile attachOnly to override global browser attachOnly",
      root: { attachOnly: false },
      profile: { attachOnly: true },
      expected: { attachOnly: true },
    },
    {
      name: "inherits headless from global browser config when profile override is not set",
      root: { headless: true },
      profile: {},
      expected: { headless: true },
    },
    {
      name: "allows profile headless to override global browser headless",
      root: { headless: false },
      profile: { headless: true },
      expected: { headless: true },
    },
    {
      name: "allows profile headless=false to override global browser headless=true",
      root: { headless: true },
      profile: { headless: false },
      expected: { headless: false },
    },
    {
      name: "inherits executablePath from global browser config when profile override is not set",
      root: { executablePath: "~/bin/chrome-global" },
      profile: {},
      expected: { executablePath: path.resolve(os.homedir(), "bin/chrome-global") },
    },
    {
      name: "allows profile executablePath to override global browser executablePath",
      root: { executablePath: "/usr/bin/chrome-global" },
      profile: { executablePath: " ~/bin/chrome-profile " },
      expected: { executablePath: path.resolve(os.homedir(), "bin/chrome-profile") },
    },
    {
      name: "falls back to global executablePath when profile executablePath is blank",
      root: { executablePath: "/usr/bin/chrome-global" },
      profile: { executablePath: "   " },
      expected: { executablePath: "/usr/bin/chrome-global" },
    },
  ])("$name", ({ root, profile, expected }) => {
    expect(
      resolveRequiredProfile(
        {
          ...root,
          profiles: {
            remote: { cdpUrl: "http://127.0.0.1:9222", ...profile },
          },
        },
        "remote",
      ),
    ).toMatchObject(expected);
  });

  describe("managed browser headless mode", () => {
    it.each([
      {
        name: "defaults local managed profiles to headed",
        config: {},
        profileName: "jt",
        expected: { headless: false, source: "default" },
      },
      {
        name: "defaults remote CDP profiles to headed",
        config: withProfile("remote", { cdpUrl: "http://10.0.0.42:9222" }),
        profileName: "remote",
        expected: { headless: false, source: "default" },
      },
      {
        name: "lets explicit profile headless=false beat global headless=true",
        config: withProfile("jt", { cdpPort: 19800, headless: false }, { headless: true }),
        profileName: "jt",
        expected: { headless: false, source: "profile" },
      },
      {
        name: "reports explicit global headless=false as config",
        config: { headless: false },
        profileName: "jt",
        expected: { headless: false, source: "config" },
      },
      {
        name: "lets JT_BROWSER_HEADLESS override profile/global config",
        config: withProfile("jt", { cdpPort: 19800, headless: false }),
        profileName: "jt",
        headlessEnv: "1",
        expected: { headless: true, source: "env" },
      },
      {
        name: "lets request-local headless override beat env and profile/global config",
        config: withProfile("jt", { cdpPort: 19800, headless: false }, { headless: false }),
        profileName: "jt",
        headlessEnv: "0",
        headlessOverride: true,
        expected: { headless: true, source: "request" },
      },
    ])("$name", ({ config, profileName, headlessEnv, headlessOverride, expected }) => {
      const resolved = resolveBrowserConfig(config);
      const profile = resolveProfile(resolved, profileName)!;
      expect(
        resolveManagedBrowserHeadlessMode(resolved, profile, {
          headlessOverride,
          env: { [BROWSER_HEADLESS_ENV_KEY]: headlessEnv },
        }),
      ).toEqual(expected);
    });
  });

  describe("managed browser startup timeouts", () => {
    it("uses defaults for local launch and post-launch readiness windows", () => {
      const resolved = resolveBrowserConfig({});

      expect(resolved.localLaunchTimeoutMs).toBe(15_000);
      expect(resolved.localCdpReadyTimeoutMs).toBe(8_000);
    });
  });

  it.each([
    {
      name: "uses base protocol for profiles with only cdpPort",
      config: withProfile("work", { cdpPort: 18801 }, { cdpUrl: "https://example.com:9443" }),
      profileName: "work",
      expected: { cdpUrl: "https://example.com:18801" },
    },
    {
      name: "preserves wss:// cdpUrl with query params for the default profile",
      config: { cdpUrl: "wss://connect.browserbase.com?apiKey=test-key" },
      profileName: "jt",
      expected: {
        cdpUrl: "wss://connect.browserbase.com/?apiKey=test-key",
        cdpHost: "connect.browserbase.com",
        cdpPort: 443,
        cdpIsLoopback: false,
      },
    },
    {
      name: "preserves loopback direct WebSocket cdpUrl for explicit profiles",
      config: withProfile("localws", {
        cdpUrl: "ws://127.0.0.1:9222/devtools/browser/ABC?token=test-key",
      }),
      profileName: "localws",
      expected: {
        cdpUrl: "ws://127.0.0.1:9222/devtools/browser/ABC?token=test-key",
        cdpPort: 9222,
        cdpIsLoopback: true,
      },
    },
    {
      name: "URL with non-default port wins over cdpPort",
      config: withProfile("jt", { cdpPort: 19800, cdpUrl: "http://127.0.0.1:9222" }),
      profileName: "jt",
      expected: { cdpPort: 9222, cdpUrl: "http://127.0.0.1:9222" },
    },
    {
      name: "URL with explicit default port :80 wins over cdpPort",
      config: withProfile("jt", { cdpPort: 19800, cdpUrl: "http://127.0.0.1:80" }),
      profileName: "jt",
      expected: { cdpPort: 80, cdpUrl: "http://127.0.0.1:80" },
    },
    {
      name: "URL without port defers to cdpPort",
      config: withProfile("jt", { cdpPort: 19800, cdpUrl: "http://127.0.0.1" }),
      profileName: "jt",
      expected: { cdpPort: 19800, cdpUrl: "http://127.0.0.1:19800" },
    },
    {
      name: "URL without port and no cdpPort falls back to protocol default",
      config: withProfile("jt", { cdpUrl: "https://remote-browser.example.com" }),
      profileName: "jt",
      expected: { cdpPort: 443, cdpUrl: "https://remote-browser.example.com" },
    },
    {
      name: "stale WS devtools URL + cdpPort drops path and uses cdpPort",
      config: withProfile("chrome-cdp", {
        cdpPort: 9222,
        cdpUrl: "ws://127.0.0.1:12345/devtools/browser/old-stale-id",
        attachOnly: true,
      }),
      profileName: "chrome-cdp",
      expected: {
        cdpUrl: "http://127.0.0.1:9222",
        cdpPort: 9222,
        cdpIsLoopback: true,
        attachOnly: true,
      },
    },
    {
      name: "IPv6 URL without port defers to cdpPort",
      config: withProfile("jt", { cdpPort: 19800, cdpUrl: "http://[::1]" }),
      profileName: "jt",
      expected: { cdpPort: 19800, cdpUrl: "http://[::1]:19800" },
    },
    {
      name: "IPv6 URL with explicit port wins over cdpPort",
      config: withProfile("jt", { cdpPort: 19800, cdpUrl: "http://[::1]:9222" }),
      profileName: "jt",
      expected: { cdpPort: 9222, cdpUrl: "http://[::1]:9222" },
    },
    {
      name: "preserves profile host when dropping stale devtools WS path",
      config: withProfile(
        "chrome-local",
        { cdpPort: 9222, cdpUrl: "ws://10.0.0.42:9222/devtools/browser/stale-id" },
        { cdpUrl: "http://devbox.local:9000" },
      ),
      profileName: "chrome-local",
      // The profile WS URL owns the host even when a global cdpUrl is configured.
      expected: {
        cdpUrl: "http://10.0.0.42:9222",
        cdpHost: "10.0.0.42",
        cdpIsLoopback: false,
      },
    },
  ])("$name", ({ config, profileName, expected }) => {
    expect(resolveRequiredProfile(config, profileName)).toMatchObject(expected);
  });

  describe("cdpPort vs cdpUrl port precedence", () => {
    it("URL with explicit default port preserves normalized URL details", () => {
      const resolved = resolveBrowserConfig({
        profiles: {
          secure: {
            cdpPort: 19800,
            cdpUrl: "https://user:pass@remote-browser.example.com:443/json/version?token=abc#frag",
            driver: "jt",
          },
          websocket: {
            cdpPort: 19800,
            cdpUrl: "wss://remote-browser.example.com:443/json/version?token=abc",
            driver: "jt",
          },
          ipv6: {
            cdpPort: 19800,
            cdpUrl: "http://[::1]:80/json/version?token=abc",
            driver: "jt",
          },
        },
      });

      const secure = resolveProfile(resolved, "secure");
      expect(secure?.cdpPort).toBe(443);
      expect(secure?.cdpUrl).toBe(
        "https://user:pass@remote-browser.example.com:443/json/version?token=abc#frag",
      );

      const websocket = resolveProfile(resolved, "websocket");
      expect(websocket?.cdpPort).toBe(443);
      expect(websocket?.cdpUrl).toBe("wss://remote-browser.example.com:443/json/version?token=abc");

      const ipv6 = resolveProfile(resolved, "ipv6");
      expect(ipv6?.cdpPort).toBe(80);
      expect(ipv6?.cdpUrl).toBe("http://[::1]:80/json/version?token=abc");
    });

    it("userinfo colons without a URL port defer to cdpPort", () => {
      const resolved = resolveBrowserConfig({
        profiles: {
          jt: {
            cdpPort: 19800,
            cdpUrl: "http://user:pass@127.0.0.1/json/version",
            driver: "jt",
          },
        },
      });
      const profile = resolveProfile(resolved, "jt");
      expect(profile?.cdpPort).toBe(19800);
      expect(profile?.cdpUrl).toBe("http://user:pass@127.0.0.1:19800/json/version");
    });
  });

  it("rejects openclaw profiles without cdpPort or cdpUrl", () => {
    const resolved = resolveBrowserConfig(withProfile("bad", { driver: "jt" }));
    expect(() => resolveProfile(resolved, "bad")).toThrow("must define cdpPort or cdpUrl");
  });

  it("rejects unsupported protocols", () => {
    expect(() => resolveBrowserConfig({ cdpUrl: "ftp://127.0.0.1:19791" })).toThrow(
      "must be http(s) or ws(s)",
    );
  });

  it.each([
    {
      name: "defaults extraArgs to empty array when not provided",
      config: undefined,
      expected: [],
    },
    {
      name: "filters out empty strings and whitespace-only entries from extraArgs",
      config: { extraArgs: ["--flag", "", "  ", "--other"] },
      expected: ["--flag", "--other"],
    },
    {
      name: "filters out non-string entries from extraArgs",
      config: {
        extraArgs: ["--flag", 42, null, undefined, true, "--other"] as unknown as string[],
      },
      expected: ["--flag", "--other"],
    },
    {
      name: "defaults extraArgs to empty array when set to non-array",
      config: { extraArgs: "not-an-array" as unknown as string[] },
      expected: [],
    },
  ] as Array<{ name: string; config: BrowserConfig | undefined; expected: string[] }>)(
    "$name",
    ({ config, expected }) => {
      expect(resolveBrowserConfig(config).extraArgs).toStrictEqual(expected);
    },
  );

  it.each([
    {
      name: "resolves browser SSRF policy when configured",
      config: {
        ssrfPolicy: {
          allowPrivateNetwork: true,
          allowRfc2544BenchmarkRange: true,
          allowIpv6UniqueLocalRange: true,
          allowedHostnames: [" localhost ", " *.trusted.example ", ""],
        },
      } as unknown as BrowserConfig,
      expected: {
        dangerouslyAllowPrivateNetwork: true,
        allowRfc2544BenchmarkRange: true,
        allowIpv6UniqueLocalRange: true,
        allowedHostnames: ["localhost", "*.trusted.example"],
      },
    },
    {
      name: "defaults browser SSRF policy to strict mode when unset",
      config: {},
      expected: {},
    },
    {
      name: "supports explicit strict mode by disabling private network access",
      config: { ssrfPolicy: { dangerouslyAllowPrivateNetwork: false } },
      expected: { dangerouslyAllowPrivateNetwork: false },
    },
    {
      name: "preserves legacy explicit strict mode from allowPrivateNetwork=false",
      config: { ssrfPolicy: { allowPrivateNetwork: false } } as unknown as BrowserConfig,
      expected: { dangerouslyAllowPrivateNetwork: false },
    },
    {
      name: "keeps allowlist-only browser SSRF policy strict by default",
      config: {
        ssrfPolicy: { allowedHostnames: ["example.com", "*.example.com"] },
      } as unknown as BrowserConfig,
      expected: { allowedHostnames: ["example.com", "*.example.com"] },
    },
    {
      name: "keeps configured profile cdpUrls out of the shared browser SSRF policy",
      config: withProfile("remote", {
        cdpUrl: "http://172.29.128.1:9223",
      }),
      expected: {},
    },
  ])("$name", ({ config, expected }) => {
    expect(resolveBrowserConfig(config).ssrfPolicy).toStrictEqual(expected);
  });

  it.each([
    {
      name: "resolves existing-session profiles without cdpPort or cdpUrl",
      config: {
        profiles: { "chrome-live": { driver: "existing-session", attachOnly: true } },
      },
      profileName: "chrome-live",
      exact: true,
      expected: {
        name: "chrome-live",
        engine: "chromium",
        driver: "existing-session",
        attachOnly: true,
        cdpPort: 0,
        cdpUrl: "",
        cdpHost: "",
        cdpIsLoopback: true,
        color: "#FF4500",
        executablePath: undefined,
        headless: false,
        headlessSource: "default",
        mcpArgs: undefined,
        mcpCommand: undefined,
        userDataDir: undefined,
      },
    },
    {
      name: "expands tilde-prefixed userDataDir for existing-session profiles",
      config: withProfile("brave", {
        driver: "existing-session",
        attachOnly: true,
        userDataDir: "~/Library/Application Support/BraveSoftware/Brave-Browser",
      }),
      profileName: "brave",
      expected: {
        driver: "existing-session",
        userDataDir: resolveUserPath("~/Library/Application Support/BraveSoftware/Brave-Browser"),
      },
    },
    {
      name: "resolves Chrome MCP command, args, and endpoint URL for existing-session profiles",
      config: withProfile("chrome-live", {
        driver: "existing-session",
        attachOnly: true,
        cdpUrl: "http://127.0.0.1:9222/",
        mcpCommand: " /usr/local/bin/chrome-devtools-mcp ",
        mcpArgs: ["--no-usage-statistics", " ", "--performanceCrux", "false"],
      }),
      profileName: "chrome-live",
      expected: {
        driver: "existing-session",
        cdpUrl: "http://127.0.0.1:9222",
        cdpHost: "127.0.0.1",
        cdpIsLoopback: true,
        mcpCommand: "/usr/local/bin/chrome-devtools-mcp",
        mcpArgs: ["--no-usage-statistics", "--performanceCrux", "false"],
      },
    },
    {
      name: "applies top-level cdpUrl to an existing-session default profile",
      config: { defaultProfile: "user", cdpUrl: "http://127.0.0.1:9222/" },
      profileName: "user",
      expectedDefaultProfile: "user",
      expected: {
        driver: "existing-session",
        cdpUrl: "http://127.0.0.1:9222",
        cdpHost: "127.0.0.1",
        cdpIsLoopback: true,
      },
    },
    {
      name: "keeps explicit existing-session profile cdpUrl over the top-level cdpUrl",
      config: withProfile(
        "chrome-live",
        {
          driver: "existing-session",
          attachOnly: true,
          cdpUrl: "http://127.0.0.1:9333",
        },
        { defaultProfile: "chrome-live", cdpUrl: "http://127.0.0.1:9222" },
      ),
      profileName: "chrome-live",
      expected: { driver: "existing-session", cdpUrl: "http://127.0.0.1:9333" },
    },
    {
      name: "preserves direct websocket cdpUrl for existing-session profiles",
      config: withProfile("chrome-live", {
        driver: "existing-session",
        attachOnly: true,
        cdpUrl: "ws://127.0.0.1:9222/devtools/browser/ABC?token=test-key",
      }),
      profileName: "chrome-live",
      expected: {
        cdpUrl: "ws://127.0.0.1:9222/devtools/browser/ABC?token=test-key",
        cdpHost: "127.0.0.1",
        cdpIsLoopback: true,
      },
    },
  ] as Array<{
    name: string;
    config: BrowserConfig;
    profileName: string;
    exact?: boolean;
    expectedDefaultProfile?: string;
    expected: Record<string, unknown>;
  }>)("$name", ({ config, profileName, exact, expectedDefaultProfile, expected }) => {
    const resolved = resolveBrowserConfig(config);
    if (expectedDefaultProfile) {
      expect(resolved.defaultProfile).toBe(expectedDefaultProfile);
    }
    const profile = resolveProfile(resolved, profileName);
    if (exact) {
      expect(profile).toStrictEqual(expected);
    } else {
      expect(profile).toMatchObject(expected);
    }
  });

  it("sets usesChromeMcp only for existing-session profiles", () => {
    const resolved = resolveBrowserConfig({
      profiles: {
        "chrome-live": { driver: "existing-session", attachOnly: true },
        work: { cdpPort: 18801 },
      },
    });

    const existingSession = resolveProfile(resolved, "chrome-live")!;
    expect(getBrowserProfileCapabilities(existingSession).usesChromeMcp).toBe(true);

    const managed = resolveProfile(resolved, "jt")!;
    expect(getBrowserProfileCapabilities(managed).usesChromeMcp).toBe(false);

    const work = resolveProfile(resolved, "work")!;
    expect(getBrowserProfileCapabilities(work).usesChromeMcp).toBe(false);
  });

  it("resolves a configured custom default profile", () => {
    const resolved = resolveBrowserConfig({
      defaultProfile: "custom",
      profiles: {
        custom: { cdpPort: 19999 },
      },
    });

    const profile = resolveProfile(resolved, resolved.defaultProfile);
    expect(resolved.defaultProfile).toBe("custom");
    expect(profile?.name).toBe("custom");
    expect(profile?.cdpPort).toBe(19999);
  });
});
