// Browser tests cover doctor plugin behavior.
import { describe, expect, it } from "vitest";
import type { BrowserStatus } from "./client.types.js";
import { buildBrowserDoctorReport } from "./doctor.js";

function makeStatus(overrides: Partial<BrowserStatus> = {}): BrowserStatus {
  return {
    enabled: true,
    profile: "jt",
    driver: "jt",
    transport: "cdp",
    running: false,
    cdpReady: false,
    cdpHttp: false,
    pid: null,
    cdpPort: 19800,
    cdpUrl: "http://127.0.0.1:19800",
    chosenBrowser: null,
    detectedBrowser: "chromium",
    detectedExecutablePath: "/usr/bin/chromium",
    detectError: null,
    userDataDir: "/tmp/openclaw",
    color: "#FF4500",
    headless: false,
    noSandbox: false,
    executablePath: null,
    attachOnly: false,
    ...overrides,
  };
}

function collectWarningCheckIds(checks: readonly { id: string; status: string }[]): string[] {
  return checks.filter((check) => check.status === "warn").map((check) => check.id);
}

describe("buildBrowserDoctorReport", () => {
  it("reports stopped managed browsers as launchable diagnostics", () => {
    const report = buildBrowserDoctorReport({
      env: { DISPLAY: ":99" },
      uid: 1000,
      status: makeStatus(),
    });

    expect(report.ok).toBe(true);
    const websocketCheck = report.checks.find((check) => check.id === "cdp-websocket");
    expect(websocketCheck?.status).toBe("info");
    expect(websocketCheck?.summary).toBe("Browser is launchable but not running");
    expect(report.checks.find((check) => check.id === "extension-version")).toBeUndefined();
  });

  it("fails when Chrome MCP attach is not ready", () => {
    const report = buildBrowserDoctorReport({
      status: makeStatus({
        profile: "user",
        driver: "existing-session",
        transport: "chrome-mcp",
        cdpPort: null,
        cdpUrl: null,
        detectedBrowser: null,
        detectedExecutablePath: null,
        userDataDir: null,
        color: "#00AA00",
        attachOnly: true,
      }),
    });

    expect(report.ok).toBe(false);
    const attachCheck = report.checks.find((check) => check.id === "attach-target");
    expect(attachCheck?.status).toBe("fail");
    expect(report.checks.find((check) => check.id === "extension-version")).toBeUndefined();
  });

  it("keeps managed launch warnings non-fatal", () => {
    const report = buildBrowserDoctorReport({
      status: makeStatus({
        detectedBrowser: null,
        detectedExecutablePath: null,
        headlessSource: "config",
      }),
    });

    expect(report.ok).toBe(true);
    expect(collectWarningCheckIds(report.checks)).toEqual(["managed-executable"]);
  });
  it("reports cached software graphics facts without failing doctor", () => {
    const report = buildBrowserDoctorReport({
      status: makeStatus({
        running: true,
        cdpReady: true,
        cdpHttp: true,
        pid: 4321,
        chosenBrowser: "chromium",
        headless: true,
        graphics: {
          status: "available",
          observedAt: 123,
          acceleration: "software",
          renderer: "ANGLE (Google, SwiftShader Device)",
          vendor: "Google Inc.",
          version: "OpenGL ES 3.0",
          backend: "(gl=angle,angle=swiftshader)",
          devices: [],
          featureStatus: { webgl: "enabled_readback" },
          disabledFeatures: [],
          driverBugWorkarounds: [],
          videoDecoding: [],
          videoEncoding: [],
        },
      }),
    });

    expect(report.ok).toBe(true);
    const graphicsCheck = report.checks.find((check) => check.id === "graphics");
    expect(graphicsCheck?.status).toBe("info");
    expect(graphicsCheck?.summary).toContain("software");
    expect(graphicsCheck?.summary).toContain("SwiftShader");
  });

  it("warns when a running managed browser cannot provide graphics facts", () => {
    const report = buildBrowserDoctorReport({
      status: makeStatus({
        running: true,
        cdpReady: true,
        cdpHttp: true,
        pid: 4321,
        chosenBrowser: "chromium",
        headless: true,
        graphics: {
          status: "unavailable",
          observedAt: 123,
          reason: "SystemInfo domain unavailable",
        },
      }),
    });

    expect(report.ok).toBe(true);
    const graphicsCheck = report.checks.find((check) => check.id === "graphics");
    expect(graphicsCheck).toMatchObject({
      status: "warn",
      summary: "unavailable: SystemInfo domain unavailable",
    });
  });
});
