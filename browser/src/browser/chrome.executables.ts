/** Chromium-family executable discovery across supported platforms. */
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { pathExistsSync as exists } from "#host/security-runtime";
import { normalizeLowercaseStringOrEmpty } from "#host/string-coerce-runtime";
import { execBrowserProbe } from "./chrome.executable-probe.js";
import type { ResolvedBrowserConfig } from "./config.js";

/** Browser executable candidate with product metadata and filesystem path. */
export type BrowserExecutable = {
  kind: "brave" | "canary" | "chromium" | "chrome" | "custom" | "edge";
  path: string;
};
const CHROMIUM_BUNDLE_IDS = new Set([
  "com.google.Chrome",
  "com.google.Chrome.beta",
  "com.google.Chrome.canary",
  "com.google.Chrome.dev",
  "com.brave.Browser",
  "com.brave.Browser.beta",
  "com.brave.Browser.nightly",
  "com.microsoft.Edge",
  "com.microsoft.EdgeBeta",
  "com.microsoft.EdgeDev",
  "com.microsoft.EdgeCanary",
  // Edge LaunchServices IDs (used in macOS default browser registration —
  // these differ from CFBundleIdentifier and are what plutil returns)
  "com.microsoft.edgemac",
  "com.microsoft.edgemac.beta",
  "com.microsoft.edgemac.dev",
  "com.microsoft.edgemac.canary",
  "org.chromium.Chromium",
  "com.vivaldi.Vivaldi",
  "com.operasoftware.Opera",
  "com.operasoftware.OperaGX",
  "com.yandex.desktop.yandex-browser",
  "company.thebrowser.Browser", // Arc
]);

function isExecutable(filePath: string): boolean {
  try {
    if (!fs.statSync(filePath).isFile()) {
      return false;
    }
    fs.accessSync(filePath, fs.constants.X_OK);
    return true;
  } catch {
    return false;
  }
}

function inferKindFromIdentifier(identifier: string): BrowserExecutable["kind"] {
  const id = normalizeLowercaseStringOrEmpty(identifier);
  if (id.includes("brave")) {
    return "brave";
  }
  if (id.includes("edge")) {
    return "edge";
  }
  if (id.includes("chromium")) {
    return "chromium";
  }
  if (id.includes("canary")) {
    return "canary";
  }
  if (
    id.includes("opera") ||
    id.includes("vivaldi") ||
    id.includes("yandex") ||
    id.includes("thebrowser")
  ) {
    return "chromium";
  }
  return "chrome";
}

function detectDefaultChromiumExecutableMac(): BrowserExecutable | null {
  const bundleId = detectDefaultBrowserBundleIdMac();
  if (!bundleId || !CHROMIUM_BUNDLE_IDS.has(bundleId)) {
    return null;
  }

  const appPathRaw = execBrowserProbe("/usr/bin/osascript", [
    "-e",
    `POSIX path of (path to application id "${bundleId}")`,
  ]);
  if (!appPathRaw) {
    return null;
  }
  const appPath = appPathRaw.replace(/\/$/, "");
  const exeName = execBrowserProbe("/usr/bin/defaults", [
    "read",
    path.join(appPath, "Contents", "Info"),
    "CFBundleExecutable",
  ]);
  if (!exeName) {
    return null;
  }
  const exePath = path.join(appPath, "Contents", "MacOS", exeName);
  if (!isExecutable(exePath)) {
    return null;
  }
  return { kind: inferKindFromIdentifier(bundleId), path: exePath };
}

function detectDefaultBrowserBundleIdMac(): string | null {
  const plistPath = path.join(
    os.homedir(),
    "Library/Preferences/com.apple.LaunchServices/com.apple.launchservices.secure.plist",
  );
  if (!exists(plistPath)) {
    return null;
  }
  const handlersRaw = execBrowserProbe(
    "/usr/bin/plutil",
    ["-extract", "LSHandlers", "json", "-o", "-", "--", plistPath],
    2000,
    5 * 1024 * 1024,
  );
  if (!handlersRaw) {
    return null;
  }
  let handlers: unknown;
  try {
    handlers = JSON.parse(handlersRaw);
  } catch {
    return null;
  }
  if (!Array.isArray(handlers)) {
    return null;
  }

  const resolveScheme = (scheme: string) => {
    let candidate: string | null = null;
    for (const entry of handlers) {
      if (!entry || typeof entry !== "object") {
        continue;
      }
      const record = entry as Record<string, unknown>;
      if (record.LSHandlerURLScheme !== scheme) {
        continue;
      }
      const role =
        (typeof record.LSHandlerRoleAll === "string" && record.LSHandlerRoleAll) ||
        (typeof record.LSHandlerRoleViewer === "string" && record.LSHandlerRoleViewer) ||
        null;
      if (role) {
        candidate = role;
      }
    }
    return candidate;
  };

  return resolveScheme("http") ?? resolveScheme("https");
}

function findFirstExecutable(candidates: Array<BrowserExecutable>): BrowserExecutable | null {
  return candidates.find((candidate) => isExecutable(candidate.path)) ?? null;
}

function findFirstChromeExecutable(candidates: string[]): BrowserExecutable | null {
  const candidate = candidates.find((filePath) => isExecutable(filePath));
  if (!candidate) {
    return null;
  }
  const normalizedPath = normalizeLowercaseStringOrEmpty(candidate);
  return {
    kind: ["beta", "canary", "sxs", "unstable"].some((name) => normalizedPath.includes(name))
      ? "canary"
      : "chrome",
    path: candidate,
  };
}

function chromeExecutableCandidatesMac(): BrowserExecutable[] {
  const applications: Array<[BrowserExecutable["kind"], string]> = [
    ["chrome", "Google Chrome"],
    ["brave", "Brave Browser"],
    ["edge", "Microsoft Edge"],
    ["chromium", "Chromium"],
    ["canary", "Google Chrome Canary"],
  ];
  const roots = ["/Applications", path.join(os.homedir(), "Applications")];
  return applications.flatMap(([kind, name]) =>
    roots.map((root) => ({
      kind,
      path: path.join(root, `${name}.app`, "Contents", "MacOS", name),
    })),
  );
}

function googleChromeCandidatePaths(candidates: BrowserExecutable[]): string[] {
  return candidates
    .filter(({ kind }) => kind === "chrome" || kind === "canary")
    .map((candidate) => candidate.path);
}

/** Find an installed Google Chrome (or Canary). */
export function findGoogleChromeExecutable(): BrowserExecutable | null {
  return findFirstChromeExecutable(googleChromeCandidatePaths(chromeExecutableCandidatesMac()));
}

/** Resolve the preferred Chromium-family executable: the configured one, the default browser, then the installed ones. */
export function findBrowserExecutable(resolved: ResolvedBrowserConfig): BrowserExecutable | null {
  if (resolved.executablePath) {
    if (!exists(resolved.executablePath)) {
      throw new Error(`browser.executablePath not found: ${resolved.executablePath}`);
    }
    return { kind: "custom", path: resolved.executablePath };
  }
  return (
    detectDefaultChromiumExecutableMac() ?? findFirstExecutable(chromeExecutableCandidatesMac())
  );
}
