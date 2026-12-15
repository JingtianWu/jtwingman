import {
  getRuntimeConfig,
  resolveBrowserConfig,
  resolveProfile,
  getBrowserProfileCapabilities,
} from "./browser-tool.runtime.js";

export function resolveBrowserBaseUrl(): string | undefined {
  const cfg = getRuntimeConfig();
  const resolved = resolveBrowserConfig(cfg.browser);
  if (!resolved.enabled) {
    throw new Error("Browser control is disabled. Set [browser] enabled = true in JT's settings.");
  }
  return undefined;
}

const DEFAULT_EXISTING_SESSION_MANAGE_TIMEOUT_MS = 45_000;
const EXISTING_SESSION_MANAGE_ACTIONS = new Set([
  "status",
  "start",
  "stop",
  "profiles",
  "tabs",
  "open",
  "focus",
  "close",
]);
const PERSISTENT_TAB_ACTIONS = new Set(["profiles", "tabs", "open", "focus", "close"]);

function hasExistingSessionProfile(resolved: ReturnType<typeof resolveBrowserConfig>) {
  return Object.keys(resolved.profiles).some((name) => {
    const candidate = resolveProfile(resolved, name);
    return candidate ? getBrowserProfileCapabilities(candidate).usesChromeMcp : false;
  });
}

export function resolveBrowserToolTimeoutMs({
  requestedTimeoutMs,
  action,
  isUserBrowserProfile,
  usesPersistentPlaywright,
  resolvedBrowser,
}: {
  requestedTimeoutMs?: number;
  action: string;
  isUserBrowserProfile: boolean;
  usesPersistentPlaywright: boolean;
  resolvedBrowser: ReturnType<typeof resolveBrowserConfig>;
}) {
  if (requestedTimeoutMs !== undefined) {
    return requestedTimeoutMs;
  }
  if (
    EXISTING_SESSION_MANAGE_ACTIONS.has(action) &&
    (isUserBrowserProfile || (action === "profiles" && hasExistingSessionProfile(resolvedBrowser)))
  ) {
    return DEFAULT_EXISTING_SESSION_MANAGE_TIMEOUT_MS;
  }
  if (PERSISTENT_TAB_ACTIONS.has(action) && usesPersistentPlaywright) {
    return resolvedBrowser.actionTimeoutMs;
  }
  return undefined;
}
