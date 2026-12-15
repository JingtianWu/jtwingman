import type { ServiceConfig } from "#host/config-contracts";
import { createSubsystemLogger } from "#host/logging-core";
import { asNullableRecord, normalizeOptionalString } from "#host/string-coerce-runtime";
import { parseBrowserMajorVersion, readBrowserVersion } from "./browser/chrome.executable-probe.js";
import { findBrowserExecutable, findGoogleChromeExecutable } from "./browser/chrome.executables.js";
import { resolveBrowserConfig } from "./browser/config.js";

const CHROME_MCP_MIN_MAJOR = 144;
const REMOTE_DEBUGGING_PAGES = [
  "chrome://inspect/#remote-debugging",
  "brave://inspect/#remote-debugging",
  "edge://inspect/#remote-debugging",
].join(", ");

type ExistingSessionProfile = {
  name: string;
  userDataDir?: string;
};

function collectBrowserDoctorProfiles(cfg: ServiceConfig) {
  const browser = asNullableRecord(cfg.browser);
  const managed = new Map<string, ExistingSessionProfile>();
  const chromeMcp = new Map<string, ExistingSessionProfile>();
  const defaultProfile = normalizeOptionalString(browser?.defaultProfile);
  if (defaultProfile) {
    (defaultProfile === "user" ? chromeMcp : managed).set(defaultProfile, {
      name: defaultProfile,
    });
  }
  for (const [name, rawProfile] of Object.entries(asNullableRecord(browser?.profiles) ?? {})) {
    const profile = asNullableRecord(rawProfile);
    if (normalizeOptionalString(profile?.driver) === "existing-session") {
      chromeMcp.set(name, { name, userDataDir: normalizeOptionalString(profile?.userDataDir) });
    } else {
      managed.set(name, { name });
    }
  }
  return {
    managed: [...managed.values()].toSorted((a, b) => a.name.localeCompare(b.name)),
    chromeMcp: [...chromeMcp.values()].toSorted((a, b) => a.name.localeCompare(b.name)),
  };
}

type ReadinessNote = (message: string, title: string) => void;

const log = createSubsystemLogger("browser").child("doctor");
const logReadiness: ReadinessNote = (message, title) => log.info(`${title}:\n${message}`);

/** Logs what the browser service needs on this host, from the settings and installed browsers. */
export async function noteChromeMcpBrowserReadiness(
  cfg: ServiceConfig,
  deps?: {
    noteFn?: ReadinessNote;
    resolveManagedExecutable?: typeof findBrowserExecutable;
    resolveChromeExecutable?: () => { path: string } | null;
    readVersion?: (executablePath: string) => string | null;
  },
) {
  const noteFn = deps?.noteFn ?? logReadiness;
  const resolveManagedExecutable = deps?.resolveManagedExecutable ?? findBrowserExecutable;
  const resolveChromeExecutable = deps?.resolveChromeExecutable ?? findGoogleChromeExecutable;
  const readVersion = deps?.readVersion ?? readBrowserVersion;
  const { managed: managedProfiles, chromeMcp: profiles } = collectBrowserDoctorProfiles(cfg);
  const managedProfileLabel = managedProfiles.map((profile) => profile.name).join(", ");
  const resolved = resolveBrowserConfig(cfg.browser);
  {
    const importEnabled = cfg.browser?.allowSystemProfileImport !== false;
    noteFn(
      [
        `- System browser profile cookie import is ${importEnabled ? "enabled" : "disabled"} (browser.allowSystemProfileImport).`,
        "- System browser profile discovery is left to action=profiles; this check does not read them.",
        "- This check does not access the macOS Keychain; importing asks for consent separately.",
      ].join("\n"),
      "Browser",
    );
  }
  const browserExecutable = managedProfiles.length > 0 ? resolveManagedExecutable(resolved) : null;
  if (!browserExecutable && managedProfiles.length > 0) {
    noteFn(
      [
        `- JT-managed browser profile(s) are configured: ${managedProfileLabel}.`,
        "- No Chromium-based browser executable was found on this host for JT-managed launch.",
        "- Install Chrome, Chromium, Brave, Edge, or set browser.executablePath explicitly.",
      ].join("\n"),
      "Browser",
    );
  }
  if (profiles.length === 0) {
    return;
  }

  const explicitProfiles = profiles.filter((profile) => profile.userDataDir);
  const autoConnectProfiles = profiles.filter((profile) => !profile.userDataDir);
  const profileLabel = profiles.map((profile) => profile.name).join(", ");

  if (autoConnectProfiles.length === 0) {
    noteFn(
      [
        `- Chrome MCP existing-session is configured for profile(s): ${profileLabel}.`,
        "- These profiles use an explicit Chromium user data directory instead of Chrome's default auto-connect path.",
        `- Verify the matching Chromium-based browser is version ${CHROME_MCP_MIN_MAJOR}+ on this Mac.`,
        `- Enable remote debugging in that browser's inspect page (${REMOTE_DEBUGGING_PAGES}).`,
        "- Keep the browser running and accept the attach consent prompt the first time JT connects.",
      ].join("\n"),
      "Browser",
    );
    return;
  }

  const chrome = resolveChromeExecutable();
  const autoProfileLabel = autoConnectProfiles.map((profile) => profile.name).join(", ");

  if (!chrome) {
    const lines = [
      `- Chrome MCP existing-session is configured for profile(s): ${profileLabel}.`,
      `- Google Chrome was not found on this host for auto-connect profile(s): ${autoProfileLabel}. JT does not bundle Chrome.`,
      `- Install Google Chrome ${CHROME_MCP_MIN_MAJOR}+ on this Mac, or set browser.profiles.<name>.userDataDir for a different Chromium-based browser.`,
      `- Enable remote debugging in the browser inspect page (${REMOTE_DEBUGGING_PAGES}).`,
      "- Keep the browser running and accept the attach consent prompt the first time JT connects.",
      "- Headless and remote CDP flows stay on raw CDP; this check only applies to host-local Chrome MCP attach.",
    ];
    if (explicitProfiles.length > 0) {
      lines.push(
        `- Profiles with explicit userDataDir skip Chrome auto-detection: ${explicitProfiles
          .map((profile) => profile.name)
          .join(", ")}.`,
      );
    }
    noteFn(lines.join("\n"), "Browser");
    return;
  }

  const versionRaw = readVersion(chrome.path);
  const major = parseBrowserMajorVersion(versionRaw);
  const lines = [
    `- Chrome MCP existing-session is configured for profile(s): ${profileLabel}.`,
    `- Chrome path: ${chrome.path}`,
  ];

  if (!versionRaw || major === null) {
    lines.push(
      `- Could not determine the installed Chrome version. Chrome MCP requires Google Chrome ${CHROME_MCP_MIN_MAJOR}+ on this host.`,
    );
  } else if (major < CHROME_MCP_MIN_MAJOR) {
    lines.push(
      `- Detected Chrome ${versionRaw}, which is too old for Chrome MCP existing-session attach. Upgrade to Chrome ${CHROME_MCP_MIN_MAJOR}+.`,
    );
  } else {
    lines.push(`- Detected Chrome ${versionRaw}.`);
  }

  lines.push(`- Enable remote debugging in the browser inspect page (${REMOTE_DEBUGGING_PAGES}).`);
  lines.push(
    "- Keep the browser running and accept the attach consent prompt the first time JT connects.",
  );
  if (explicitProfiles.length > 0) {
    lines.push(
      `- Profiles with explicit userDataDir still need manual validation of the matching Chromium-based browser: ${explicitProfiles
        .map((profile) => profile.name)
        .join(", ")}.`,
    );
  }

  noteFn(lines.join("\n"), "Browser");
}
