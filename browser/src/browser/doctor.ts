import { formatBrowserGraphicsSummary } from "./chrome.graphics.js";
import type { BrowserStatus, BrowserTransport } from "./client.types.js";

type BrowserDoctorCheckStatus = "pass" | "warn" | "fail" | "info";

export type BrowserDoctorCheck = {
  id: string;
  label: string;
  status: BrowserDoctorCheckStatus;
  summary: string;
  fixHint?: string;
};

export type BrowserDoctorReport = {
  ok: boolean;
  profile: string;
  transport: BrowserTransport;
  checks: BrowserDoctorCheck[];
  status: BrowserStatus;
};

export function buildBrowserDoctorReport(params: {
  status: BrowserStatus;
  env?: NodeJS.ProcessEnv;
  uid?: number;
}): BrowserDoctorReport {
  const status = params.status;
  const checks: BrowserDoctorCheck[] = [];
  const transport: BrowserTransport = status.transport === "chrome-mcp" ? "chrome-mcp" : "cdp";

  checks.push({
    id: "browser-enabled",
    label: "Browser",
    status: status.enabled ? "pass" : "fail",
    summary: status.enabled ? "enabled" : "disabled",
    ...(status.enabled ? {} : { fixHint: "Set browser.enabled to true in JT's browser settings." }),
  });

  checks.push({
    id: "profile",
    label: "Profile",
    status: "pass",
    summary: `${status.profile ?? "jt"} via ${transport}`,
  });

  if (transport === "chrome-mcp") {
    checks.push({
      id: "attach-target",
      label: "Existing browser attach",
      status: status.running ? "pass" : "fail",
      summary: status.running
        ? "Chrome MCP target is reachable"
        : "Chrome MCP target is not reachable",
      ...(status.running
        ? {}
        : {
            fixHint:
              "Keep the matching Chromium browser running, enable remote debugging in chrome://inspect, and accept the attach prompt.",
          }),
    });
  } else {
    checks.push({
      id: "managed-executable",
      label: "Chromium executable",
      status: status.detectError ? "fail" : status.detectedExecutablePath ? "pass" : "warn",
      summary: status.detectError
        ? status.detectError
        : status.detectedExecutablePath
          ? `${status.detectedBrowser ?? "chromium"} at ${status.detectedExecutablePath}`
          : "No Chromium executable detected",
      ...(status.detectedExecutablePath || status.detectError
        ? {}
        : { fixHint: "Install Chrome/Chromium/Brave/Edge or set browser.executablePath." }),
    });
    checks.push({
      id: "cdp-http",
      label: "CDP HTTP",
      status: status.cdpHttp ? "pass" : status.running ? "fail" : "info",
      summary: status.cdpHttp
        ? "CDP HTTP endpoint is reachable"
        : status.running
          ? "CDP HTTP endpoint is not reachable"
          : "Browser is not currently running",
      ...(status.cdpHttp || !status.running
        ? {}
        : {
            fixHint:
              "Run the browser tool's start action, or check browser.cdpUrl and the CDP port.",
          }),
    });

    checks.push({
      id: "cdp-websocket",
      label: "CDP WebSocket",
      status: status.cdpReady ? "pass" : status.running ? "fail" : "info",
      summary: status.cdpReady
        ? "CDP WebSocket is reachable"
        : status.running
          ? "CDP WebSocket is not reachable"
          : "Browser is launchable but not running",
      ...(status.cdpReady || !status.running
        ? {}
        : { fixHint: "Check Chrome launch logs, stale locks, proxy env, and port conflicts." }),
    });

    if (status.graphics) {
      const graphicsStatus =
        status.graphics.status === "unavailable"
          ? "warn"
          : status.graphics.acceleration === "hardware"
            ? "pass"
            : "info";
      checks.push({
        id: "graphics",
        label: "Graphics",
        status: graphicsStatus,
        summary: formatBrowserGraphicsSummary(status.graphics),
      });
    }
  }

  return {
    ok: checks.every((check) => check.status !== "fail"),
    profile: status.profile ?? "jt",
    transport,
    checks,
    status,
  };
}
