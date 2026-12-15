import os from "node:os";
import path from "node:path";
import { parseBrowserHttpUrl, redactCdpUrl } from "#host/browser-cdp";
import type {
  ResolvedBrowserConfig as ResolvedBrowserConfigContract,
  ResolvedBrowserTabCleanupConfig,
} from "#host/browser-config";
import type { BrowserConfig, BrowserProfileConfig } from "#host/config-contracts";
import { mergeSsrFPolicies } from "#host/ssrf-policy";
import { isLoopbackHost, type SsrFPolicy } from "#host/ssrf-runtime";
import {
  normalizeOptionalString,
  normalizeOptionalTrimmedStringList,
  parseBooleanValue,
} from "#host/string-coerce-runtime";
import { resolveUserPath } from "#host/text-utility-runtime";
import {
  resolveBrowserControlPort,
  deriveDefaultBrowserCdpPortRange,
} from "../config/port-defaults.js";
import { normalizeChromeMcpOptions } from "./chrome-mcp-options.js";
import {
  DEFAULT_AI_SNAPSHOT_MAX_CHARS,
  DEFAULT_BROWSER_ACTION_TIMEOUT_MS,
  DEFAULT_BROWSER_DEFAULT_PROFILE_NAME,
  DEFAULT_BROWSER_EVALUATE_ENABLED,
  DEFAULT_BROWSER_LOCAL_CDP_READY_TIMEOUT_MS,
  DEFAULT_BROWSER_LOCAL_LAUNCH_TIMEOUT_MS,
  DEFAULT_BROWSER_TAB_CLEANUP_IDLE_MINUTES,
  DEFAULT_BROWSER_TAB_CLEANUP_MAX_TABS_PER_SESSION,
  DEFAULT_BROWSER_TAB_CLEANUP_SWEEP_MINUTES,
  DEFAULT_JT_BROWSER_COLOR,
  DEFAULT_JT_BROWSER_ENABLED,
  DEFAULT_JT_BROWSER_PROFILE_NAME,
} from "./constants.js";
import { resolveBrowserEngine } from "./engines/registry.js";
import type { BrowserEngineId } from "./engines/types.js";
import type { ManagedBrowserHeadlessSource, ResolvedBrowserProfile } from "./profile.types.js";
export type { ResolvedBrowserProfile } from "./profile.types.js";
export type { ResolvedBrowserTabCleanupConfig } from "#host/browser-config";

export {
  DEFAULT_AI_SNAPSHOT_MAX_CHARS,
  DEFAULT_BROWSER_ACTION_TIMEOUT_MS,
  DEFAULT_BROWSER_DEFAULT_PROFILE_NAME,
  DEFAULT_BROWSER_EVALUATE_ENABLED,
  DEFAULT_JT_BROWSER_COLOR,
  DEFAULT_JT_BROWSER_ENABLED,
  DEFAULT_JT_BROWSER_PROFILE_NAME,
  parseBrowserHttpUrl,
  redactCdpUrl,
};
export { parseBrowserHttpUrl as parseHttpUrl };

type BrowserSsrFPolicyCompat = NonNullable<BrowserConfig["ssrfPolicy"]> & {
  /**
   * Legacy raw-config alias. Keep it out of the public BrowserConfig type while
   * still accepting old user files until doctor rewrites them.
   */
  allowPrivateNetwork?: boolean;
};

/** Browser config after defaults, derived ports, and profile defaults are applied. */
export type ResolvedBrowserConfig = Omit<ResolvedBrowserConfigContract, "profiles"> & {
  headlessSource?: "config" | "default";
  profiles: Record<string, BrowserProfileConfig>;
};

/** Read a named browser profile without falling through to inherited object keys. */
export function getOwnBrowserProfile<T>(
  profiles: Record<string, T> | undefined,
  name: string,
): T | undefined {
  return profiles && Object.hasOwn(profiles, name) ? profiles[name] : undefined;
}

const DEFAULT_BROWSER_REMOTE_CDP_TIMEOUT_MS = 1_500;
const DEFAULT_BROWSER_REMOTE_CDP_HANDSHAKE_TIMEOUT_MS = 3_000;
/** Environment variable that overrides managed Chrome headless mode. */
const BROWSER_HEADLESS_ENV_KEY = "JT_BROWSER_HEADLESS";

type ManagedBrowserHeadlessMode = {
  headless: boolean;
  source: ManagedBrowserHeadlessSource;
};

/** Inputs used to resolve managed Chrome headless mode. */
export type ManagedBrowserHeadlessOptions = {
  headlessOverride?: boolean;
  env?: NodeJS.ProcessEnv;
};

function normalizeExecutablePath(raw: string | undefined): string | undefined {
  const value = normalizeOptionalString(raw);
  if (!value) {
    return undefined;
  }
  if (!/^~(?=$|[\\/])/.test(value)) {
    return value;
  }
  return path.resolve(value.replace(/^~(?=$|[\\/])/, () => os.homedir()));
}

function normalizeExistingSessionCdpUrl(
  raw: string | undefined,
  profileName: string,
): { cdpUrl: string; cdpHost: string; cdpIsLoopback: boolean } | undefined {
  const value = normalizeOptionalString(raw);
  if (!value) {
    return undefined;
  }

  let parsed: URL;
  try {
    parsed = new URL(value);
  } catch {
    throw new Error(`browser.profiles.${profileName}.cdpUrl must be a valid URL.`);
  }

  if (!["http:", "https:", "ws:", "wss:"].includes(parsed.protocol)) {
    throw new Error(`browser.profiles.${profileName}.cdpUrl must use http, https, ws, or wss.`);
  }

  const normalized =
    parsed.protocol === "http:" || parsed.protocol === "https:"
      ? parsed.toString().replace(/\/$/, "")
      : parsed.toString();
  return {
    cdpUrl: normalized,
    cdpHost: parsed.hostname,
    cdpIsLoopback: isLoopbackHost(parsed.hostname),
  };
}

export function isLocalManagedProfile(profile: ResolvedBrowserProfile): boolean {
  return (
    resolveBrowserEngine(profile.engine).descriptor.launchMode !== "attach-only" &&
    profile.driver === "jt" &&
    profile.cdpIsLoopback &&
    !profile.attachOnly
  );
}

function resolveBrowserTabCleanupConfig(
  cfg: BrowserConfig | undefined,
): ResolvedBrowserTabCleanupConfig {
  const raw = cfg?.tabCleanup;
  return {
    enabled: raw?.enabled ?? true,
    idleMinutes: DEFAULT_BROWSER_TAB_CLEANUP_IDLE_MINUTES,
    maxTabsPerSession: DEFAULT_BROWSER_TAB_CLEANUP_MAX_TABS_PER_SESSION,
    sweepMinutes: DEFAULT_BROWSER_TAB_CLEANUP_SWEEP_MINUTES,
  };
}

function resolveBrowserSsrFPolicy(cfg: BrowserConfig | undefined): SsrFPolicy | undefined {
  const rawPolicy = cfg?.ssrfPolicy as BrowserSsrFPolicyCompat | undefined;
  const allowPrivateNetwork = rawPolicy?.allowPrivateNetwork;
  const dangerouslyAllowPrivateNetwork = rawPolicy?.dangerouslyAllowPrivateNetwork;
  const hasExplicitPrivateSetting =
    allowPrivateNetwork !== undefined || dangerouslyAllowPrivateNetwork !== undefined;
  const resolved = mergeSsrFPolicies({
    ...rawPolicy,
    allowedHostnames: normalizeOptionalTrimmedStringList(rawPolicy?.allowedHostnames),
  });
  if (resolved && hasExplicitPrivateSetting) {
    delete resolved.allowPrivateNetwork;
    resolved.dangerouslyAllowPrivateNetwork =
      allowPrivateNetwork === true || dangerouslyAllowPrivateNetwork === true;
  }
  // Keep an explicit strict object so every browser guard stays fail-closed
  // even when the operator leaves the shared policy unconfigured.
  return resolved ?? (hasExplicitPrivateSetting ? { dangerouslyAllowPrivateNetwork: false } : {});
}

function assertDedicatedEngineEndpoints(profiles: Record<string, BrowserProfileConfig>): void {
  const endpoints = new Map<string, { name: string; engine?: BrowserEngineId }>();
  for (const [name, profile] of Object.entries(profiles)) {
    const endpoint = profile.cdpUrl ? URL.parse(profile.cdpUrl) : null;
    if (!endpoint) {
      continue;
    }
    const key = endpoint.toString().replace(/\/$/, "");
    const previous = endpoints.get(key);
    const adapter = resolveBrowserEngine(profile.engine);
    const dedicated = adapter.requiresDedicatedEndpoint
      ? adapter
      : previous && resolveBrowserEngine(previous.engine);
    if (previous && dedicated?.requiresDedicatedEndpoint) {
      throw new Error(
        `${dedicated.descriptor.label} requires a dedicated CDP endpoint; profiles "${previous.name}" and "${name}" share one.`,
      );
    }
    endpoints.set(key, { name, engine: profile.engine });
  }
}

/** Resolve raw browser config into runtime browser defaults. */
export function resolveBrowserConfig(cfg: BrowserConfig | undefined): ResolvedBrowserConfig {
  const enabled = cfg?.enabled ?? DEFAULT_JT_BROWSER_ENABLED;
  const evaluateEnabled = cfg?.evaluateEnabled ?? DEFAULT_BROWSER_EVALUATE_ENABLED;
  const controlPort = resolveBrowserControlPort();

  const derivedCdpRange = deriveDefaultBrowserCdpPortRange(controlPort);
  const cdpPortRangeStart = derivedCdpRange.start;
  const cdpPortRangeEnd = derivedCdpRange.end;

  const rawCdpUrl = (cfg?.cdpUrl ?? "").trim();
  let cdpInfo:
    | {
        parsed: URL;
        port: number;
        normalized: string;
      }
    | undefined;
  if (rawCdpUrl) {
    cdpInfo = parseBrowserHttpUrl(rawCdpUrl, "browser.cdpUrl");
  } else {
    const derivedPort = controlPort + 1;
    if (derivedPort > 65535) {
      throw new Error(
        `Derived CDP port (${derivedPort}) is too high; check the browser control port.`,
      );
    }
    const derived = new URL(`http://127.0.0.1:${derivedPort}`);
    cdpInfo = {
      parsed: derived,
      port: derivedPort,
      normalized: derived.toString().replace(/\/$/, ""),
    };
  }

  const headless = cfg?.headless === true;
  const headlessSource = typeof cfg?.headless === "boolean" ? "config" : "default";
  const noSandbox = cfg?.noSandbox === true;
  const attachOnly = cfg?.attachOnly === true;
  const executablePath = normalizeExecutablePath(cfg?.executablePath);
  const defaultProfile =
    normalizeOptionalString(cfg?.defaultProfile) ?? DEFAULT_BROWSER_DEFAULT_PROFILE_NAME;

  const isWsUrl = cdpInfo.parsed.protocol === "ws:" || cdpInfo.parsed.protocol === "wss:";
  const profiles = { ...cfg?.profiles };
  profiles[DEFAULT_JT_BROWSER_PROFILE_NAME] ||= {
    cdpPort: rawCdpUrl ? cdpInfo.port : cdpPortRangeStart,
    ...(rawCdpUrl && isWsUrl ? { cdpUrl: cdpInfo.normalized } : {}),
  };
  profiles.user ||= { driver: "existing-session", attachOnly: true };
  const cdpProtocol = cdpInfo.parsed.protocol === "https:" ? "https" : "http";
  const selectedProfile = getOwnBrowserProfile(profiles, defaultProfile);
  if (
    rawCdpUrl &&
    selectedProfile?.driver === "existing-session" &&
    !normalizeOptionalString(selectedProfile.cdpUrl)
  ) {
    profiles[defaultProfile] = { ...selectedProfile, cdpUrl: cdpInfo.normalized };
  }

  const extraArgs = Array.isArray(cfg?.extraArgs)
    ? cfg.extraArgs.filter(
        (value): value is string => typeof value === "string" && value.trim().length > 0,
      )
    : [];

  assertDedicatedEngineEndpoints(profiles);

  return {
    enabled,
    evaluateEnabled,
    controlPort,
    cdpPortRangeStart,
    cdpPortRangeEnd,
    cdpProtocol,
    cdpHost: cdpInfo.parsed.hostname,
    cdpIsLoopback: isLoopbackHost(cdpInfo.parsed.hostname),
    remoteCdpTimeoutMs: DEFAULT_BROWSER_REMOTE_CDP_TIMEOUT_MS,
    remoteCdpHandshakeTimeoutMs: DEFAULT_BROWSER_REMOTE_CDP_HANDSHAKE_TIMEOUT_MS,
    localLaunchTimeoutMs: DEFAULT_BROWSER_LOCAL_LAUNCH_TIMEOUT_MS,
    localCdpReadyTimeoutMs: DEFAULT_BROWSER_LOCAL_CDP_READY_TIMEOUT_MS,
    actionTimeoutMs: DEFAULT_BROWSER_ACTION_TIMEOUT_MS,
    color: DEFAULT_JT_BROWSER_COLOR,
    executablePath,
    headless,
    headlessSource,
    noSandbox,
    attachOnly,
    defaultProfile,
    profiles,
    tabCleanup: resolveBrowserTabCleanupConfig(cfg),
    ssrfPolicy: resolveBrowserSsrFPolicy(cfg),
    extraArgs,
  };
}

/** Resolve one configured browser profile by name. */
export function resolveProfile(
  resolved: ResolvedBrowserConfig,
  profileName: string,
): ResolvedBrowserProfile | null {
  const profile = getOwnBrowserProfile(resolved.profiles, profileName);
  if (!profile) {
    return null;
  }

  const adapter = resolveBrowserEngine(profile.engine);
  const engine = adapter.descriptor.id;
  if (adapter.resolveExternalProfile) {
    return adapter.resolveExternalProfile(profileName, profile);
  }

  const rawProfileUrl = profile.cdpUrl?.trim() ?? "";
  let cdpHost = resolved.cdpHost;
  let cdpPort = profile.cdpPort ?? 0;
  let cdpUrl;
  const driver: ResolvedBrowserProfile["driver"] =
    profile.driver === "existing-session" ? profile.driver : "jt";
  const headless = profile.headless ?? resolved.headless;
  const headlessSource =
    typeof profile.headless === "boolean" ? "profile" : resolved.headlessSource;
  const executablePath = normalizeExecutablePath(profile.executablePath) ?? resolved.executablePath;
  const common = {
    name: profileName,
    engine,
    color: DEFAULT_JT_BROWSER_COLOR,
    driver,
    executablePath,
  };

  if (driver === "existing-session") {
    const mcpArgs = normalizeOptionalTrimmedStringList(profile.mcpArgs) ?? undefined;
    const existingSessionCdp = normalizeExistingSessionCdpUrl(
      normalizeChromeMcpOptions({ ...profile, mcpArgs }).browserUrl,
      profileName,
    );
    return {
      ...common,
      cdpPort: 0,
      cdpUrl: existingSessionCdp?.cdpUrl ?? "",
      cdpHost: existingSessionCdp?.cdpHost ?? "",
      cdpIsLoopback: existingSessionCdp?.cdpIsLoopback ?? true,
      userDataDir: resolveUserPath(profile.userDataDir?.trim() || "") || undefined,
      mcpCommand: normalizeOptionalString(profile.mcpCommand),
      mcpArgs,
      headless,
      headlessSource,
      attachOnly: true,
    };
  }

  const hasStaleWsPath =
    rawProfileUrl !== "" &&
    cdpPort > 0 &&
    /^wss?:\/\//i.test(rawProfileUrl) &&
    /\/devtools\/browser\//i.test(rawProfileUrl);

  if (hasStaleWsPath) {
    const parsed = new URL(rawProfileUrl);
    cdpHost = parsed.hostname;
    cdpUrl = `${resolved.cdpProtocol}://${cdpHost}:${cdpPort}`;
  } else if (rawProfileUrl) {
    const parsed = parseBrowserHttpUrl(rawProfileUrl, `browser.profiles.${profileName}.cdpUrl`);
    cdpHost = parsed.parsed.hostname;
    // Port precedence: explicit URL port > configured cdpPort > protocol default.
    if (parsed.hasExplicitPort) {
      cdpPort = parsed.port;
      cdpUrl = parsed.normalizedWithPort;
    } else if (cdpPort) {
      // URL omitted the port but we have an explicit cdpPort — inject it while
      // preserving the rest of the URL (path, query, credentials, etc.).
      const rebuilt = new URL(rawProfileUrl);
      rebuilt.port = String(cdpPort);
      cdpUrl = rebuilt.toString().replace(/\/$/, "");
    } else {
      cdpPort = parsed.port;
      cdpUrl = parsed.normalized;
    }
  } else if (cdpPort) {
    cdpUrl = `${resolved.cdpProtocol}://${resolved.cdpHost}:${cdpPort}`;
  } else {
    throw new Error(`Profile "${profileName}" must define cdpPort or cdpUrl.`);
  }

  return {
    ...common,
    cdpPort,
    cdpUrl,
    cdpHost,
    cdpIsLoopback: isLoopbackHost(cdpHost),
    headless,
    headlessSource,
    attachOnly: profile.attachOnly ?? resolved.attachOnly,
  };
}

/** Resolve effective headless mode for a managed browser profile. */
export function resolveManagedBrowserHeadlessMode(
  resolved: ResolvedBrowserConfig,
  profile: ResolvedBrowserProfile,
  params: ManagedBrowserHeadlessOptions = {},
): ManagedBrowserHeadlessMode {
  if (!isLocalManagedProfile(profile)) {
    return { headless: profile.headless, source: profile.headlessSource ?? "default" };
  }

  if (typeof params.headlessOverride === "boolean") {
    return { headless: params.headlessOverride, source: "request" };
  }

  const env = params.env ?? process.env;
  const envHeadless = parseBooleanValue(env[BROWSER_HEADLESS_ENV_KEY]);
  if (envHeadless !== undefined) {
    return { headless: envHeadless, source: "env" };
  }

  const profileHeadlessSource = profile.headlessSource ?? "default";
  if (profileHeadlessSource !== "default") {
    return { headless: profile.headless, source: profileHeadlessSource };
  }
  return { headless: resolved.headless, source: "default" };
}
