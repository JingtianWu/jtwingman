import { execFileSync } from "node:child_process";
import path from "node:path";
import { normalizeOptionalString } from "#host/string-coerce-runtime";

const CHROME_VERSION_RE = /\b(\d+)(?:\.\d+){1,3}\b/g;
const BROWSER_VERSION_TIMEOUT_MS = 6000;
const MAC_PLISTBUDDY_TIMEOUT_MS = 800;

export function execBrowserProbe(
  command: string,
  args: string[],
  timeoutMs = 1200,
  maxBuffer = 1024 * 1024,
  extraEnv?: Record<string, string>,
): string | null {
  try {
    const output = execFileSync(command, args, {
      timeout: timeoutMs,
      encoding: "utf8",
      maxBuffer,
      // Probes are diagnostic: capture stdout only and never let child stderr
      // leak into the caller's stderr (e.g. doctor --json output).
      stdio: ["ignore", "pipe", "ignore"],
      ...(extraEnv ? { env: { ...process.env, ...extraEnv } } : {}),
    });
    return normalizeOptionalString(output) ?? null;
  } catch {
    return null;
  }
}

/** Read a browser executable version from platform metadata or a command-line probe. */
export function readBrowserVersion(executablePath: string): string | null {
  {
    const bundleVersion = readMacBundleBrowserVersion(executablePath);
    if (bundleVersion) {
      return bundleVersion;
    }
  }
  const output = execBrowserProbe(executablePath, ["--version"], BROWSER_VERSION_TIMEOUT_MS);
  if (!output) {
    return null;
  }
  return output.replace(/\s+/g, " ").trim();
}

function readMacBundleBrowserVersion(executablePath: string): string | null {
  const appBundlePath = resolveMacAppBundlePath(executablePath);
  if (!appBundlePath) {
    return null;
  }
  const plistPath = path.join(appBundlePath, "Contents", "Info.plist");
  return execBrowserProbe(
    "/usr/libexec/PlistBuddy",
    ["-c", "Print :CFBundleShortVersionString", plistPath],
    MAC_PLISTBUDDY_TIMEOUT_MS,
  );
}

function resolveMacAppBundlePath(executablePath: string): string | null {
  const parts = path.normalize(executablePath).split(path.sep);
  const appIndex = parts.findIndex((part) => part.endsWith(".app"));
  if (appIndex < 0) {
    return null;
  }
  return parts.slice(0, appIndex + 1).join(path.sep) || path.sep;
}

/** Parse a major browser version from a raw version string. */
export function parseBrowserMajorVersion(rawVersion: string | null | undefined): number | null {
  const matches = [...(rawVersion ?? "").matchAll(CHROME_VERSION_RE)];
  const match = matches.at(-1);
  if (!match?.[1]) {
    return null;
  }
  const major = Number.parseInt(match[1], 10);
  return Number.isFinite(major) ? major : null;
}
