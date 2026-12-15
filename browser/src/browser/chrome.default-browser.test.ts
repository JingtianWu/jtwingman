// Browser tests cover default browser executable detection on macOS.
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("node:child_process", async () => {
  const { mockNodeBuiltinModule } = await import("../test-support/node-builtin-mocks.js");
  return mockNodeBuiltinModule(
    () => vi.importActual<typeof import("node:child_process")>("node:child_process"),
    {
      execFileSync: vi.fn(),
    },
  );
});
vi.mock("node:fs", async () => {
  const { mockNodeBuiltinModule } = await import("../test-support/node-builtin-mocks.js");
  const actual = await vi.importActual<typeof import("node:fs")>("node:fs");
  const accessSync = vi.fn();
  const existsSync = vi.fn();
  const readdirSync = vi.fn();
  const readFileSync = vi.fn();
  const statSync = vi.fn();
  return mockNodeBuiltinModule(
    async () => actual,
    { accessSync, constants: actual.constants, existsSync, readdirSync, readFileSync, statSync },
    { mirrorToDefault: true },
  );
});
vi.mock("node:os", async () => {
  const { mockNodeBuiltinModule } = await import("../test-support/node-builtin-mocks.js");
  const homedir = vi.fn();
  return mockNodeBuiltinModule(
    () => vi.importActual<typeof import("node:os")>("node:os"),
    { homedir },
    { mirrorToDefault: true },
  );
});
import { execFileSync } from "node:child_process";
import * as fs from "node:fs";
import os from "node:os";
const actualFs = (await vi.importActual<{ default: typeof fs }>("node:fs")).default;
const { findBrowserExecutable, findGoogleChromeExecutable } = await import(
  "./chrome.executables.js"
);

describe("browser default executable detection", () => {
  const launchServicesPlist = "com.apple.launchservices.secure.plist";
  const chromeExecutablePath = "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";

  function mockMacDefaultBrowser(bundleId: string, appPath = ""): void {
    vi.mocked(execFileSync).mockImplementation((cmd, args) => {
      const argsStr = Array.isArray(args) ? args.join(" ") : "";
      if (cmd === "/usr/bin/plutil" && argsStr.includes("LSHandlers")) {
        return JSON.stringify([{ LSHandlerURLScheme: "http", LSHandlerRoleAll: bundleId }]);
      }
      if (cmd === "/usr/bin/osascript" && argsStr.includes("path to application id")) {
        return appPath;
      }
      if (cmd === "/usr/bin/defaults") {
        return "Google Chrome";
      }
      return "";
    });
  }

  function mockChromeExecutableExists(): void {
    vi.mocked(fs.existsSync).mockImplementation((p) => {
      const value = String(p);
      if (value.includes(launchServicesPlist)) {
        return true;
      }
      return value.includes(chromeExecutablePath);
    });
  }

  function mockExecutableAccessDeniedFor(inaccessiblePath: string): void {
    vi.mocked(fs.accessSync).mockImplementation((candidate) => {
      if (String(candidate) === inaccessiblePath) {
        throw new Error("EACCES");
      }
    });
  }

  beforeEach(() => {
    vi.mocked(execFileSync).mockReset();
    vi.mocked(fs.accessSync).mockReset();
    vi.mocked(fs.existsSync).mockReset();
    vi.mocked(fs.readdirSync).mockReset();
    vi.mocked(fs.statSync).mockReset();
    vi.mocked(fs.statSync).mockImplementation((candidate) => {
      if (!fs.existsSync(candidate)) {
        throw new Error("ENOENT");
      }
      return { isFile: () => true } as fs.Stats;
    });
    vi.mocked(fs.readFileSync).mockReset();
    vi.mocked(os.homedir).mockReset();
    vi.mocked(os.homedir).mockReturnValue("/Users/test");
    vi.spyOn(actualFs, "statSync").mockImplementation(fs.statSync);
  });

  afterEach(() => {
    vi.restoreAllMocks();
    vi.unstubAllEnvs();
  });

  it("prefers default Chromium browser on macOS", () => {
    mockMacDefaultBrowser("com.google.Chrome", "/Applications/Google Chrome.app");
    mockChromeExecutableExists();

    const exe = findBrowserExecutable({} as Parameters<typeof findBrowserExecutable>[0]);

    expect(exe?.path).toContain("Google Chrome.app/Contents/MacOS/Google Chrome");
    expect(exe?.kind).toBe("chrome");
  });
  it("detects Edge via LaunchServices bundle ID (com.microsoft.edgemac)", () => {
    const edgeExecutablePath = "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge";
    // macOS LaunchServices registers Edge as "com.microsoft.edgemac", which
    // differs from the CFBundleIdentifier "com.microsoft.Edge" in the app's
    // own Info.plist. Both must be recognised.
    //
    // The existsSync mock deliberately only returns true for the Edge path
    // when checked via the resolved osascript/defaults path — Chrome's
    // fallback candidate path is the only other "existing" binary. This
    // ensures the test fails if the default-browser detection branch is
    // broken, because the fallback candidate list would return Chrome, not
    // Edge.
    vi.mocked(execFileSync).mockImplementation((cmd, args) => {
      const argsStr = Array.isArray(args) ? args.join(" ") : "";
      if (cmd === "/usr/bin/plutil" && argsStr.includes("LSHandlers")) {
        return JSON.stringify([
          { LSHandlerURLScheme: "http", LSHandlerRoleAll: "com.microsoft.edgemac" },
        ]);
      }
      if (cmd === "/usr/bin/osascript" && argsStr.includes("path to application id")) {
        return "/Applications/Microsoft Edge.app/";
      }
      if (cmd === "/usr/bin/defaults") {
        return "Microsoft Edge";
      }
      return "";
    });
    vi.mocked(fs.existsSync).mockImplementation((p) => {
      const value = String(p);
      if (value.includes(launchServicesPlist)) {
        return true;
      }
      // Only Edge (via osascript resolution) and Chrome (fallback candidate)
      // "exist". If default-browser detection breaks, the resolver would
      // return Chrome from the fallback list — not Edge — failing the assert.
      return value === edgeExecutablePath || value.includes(chromeExecutablePath);
    });
    const exe = findBrowserExecutable({} as Parameters<typeof findBrowserExecutable>[0]);

    expect(exe?.path).toBe(edgeExecutablePath);
    expect(exe?.kind).toBe("edge");
  });

  it("falls back to Chrome when Edge LaunchServices lookup has no app path", () => {
    vi.mocked(execFileSync).mockImplementation((cmd, args) => {
      const argsStr = Array.isArray(args) ? args.join(" ") : "";
      if (cmd === "/usr/bin/plutil" && argsStr.includes("LSHandlers")) {
        return JSON.stringify([
          { LSHandlerURLScheme: "http", LSHandlerRoleAll: "com.microsoft.edgemac" },
        ]);
      }
      if (cmd === "/usr/bin/osascript" && argsStr.includes("path to application id")) {
        return "";
      }
      return "";
    });
    mockChromeExecutableExists();
    const exe = findBrowserExecutable({} as Parameters<typeof findBrowserExecutable>[0]);

    expect(exe?.path).toContain("Google Chrome.app/Contents/MacOS/Google Chrome");
    expect(exe?.kind).toBe("chrome");
  });

  it("falls back when default browser is non-Chromium on macOS", () => {
    mockMacDefaultBrowser("com.apple.Safari");
    mockChromeExecutableExists();

    const exe = findBrowserExecutable({} as Parameters<typeof findBrowserExecutable>[0]);

    expect(exe?.path).toContain("Google Chrome.app/Contents/MacOS/Google Chrome");
  });

  it("preserves vendor-first macOS browser discovery across system and user applications", () => {
    vi.mocked(fs.existsSync).mockReturnValue(false);

    expect(findBrowserExecutable({} as Parameters<typeof findBrowserExecutable>[0])).toBeNull();
    expect(
      vi
        .mocked(fs.existsSync)
        .mock.calls.map(([candidate]) => String(candidate))
        .filter((candidate) => candidate.includes(".app/Contents/MacOS/")),
    ).toEqual([
      "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
      "/Users/test/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
      "/Applications/Brave Browser.app/Contents/MacOS/Brave Browser",
      "/Users/test/Applications/Brave Browser.app/Contents/MacOS/Brave Browser",
      "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
      "/Users/test/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
      "/Applications/Chromium.app/Contents/MacOS/Chromium",
      "/Users/test/Applications/Chromium.app/Contents/MacOS/Chromium",
      "/Applications/Google Chrome Canary.app/Contents/MacOS/Google Chrome Canary",
      "/Users/test/Applications/Google Chrome Canary.app/Contents/MacOS/Google Chrome Canary",
    ]);
  });

  it.each([
    ["chrome", "Google Chrome"],
    ["brave", "Brave Browser"],
    ["edge", "Microsoft Edge"],
    ["chromium", "Chromium"],
    ["canary", "Google Chrome Canary"],
  ])("preserves the %s kind for a user-installed macOS browser", (kind, appName) => {
    const expectedPath = `/Users/test/Applications/${appName}.app/Contents/MacOS/${appName}`;
    vi.mocked(fs.existsSync).mockImplementation((candidate) => String(candidate) === expectedPath);

    expect(findBrowserExecutable({} as Parameters<typeof findBrowserExecutable>[0])).toEqual({
      kind,
      path: expectedPath,
    });
  });
});
