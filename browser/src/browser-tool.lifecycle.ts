import type { AgentToolResult } from "#host/agent-core";
import {
  browserDoctor,
  browserImportProfile,
  browserProfiles,
  browserSystemProfiles,
  browserStart,
  browserStatus,
  browserStop,
  jsonResult,
  normalizeOptionalString,
} from "./browser-tool.runtime.js";
import { parseSystemProfileDomains } from "./browser/system-profile-domains.js";

/**
 * Read importable system profiles. Other profile sources remain useful when
 * discovery is unavailable, so failures become an explicit degradation fact.
 */
async function readHostSystemProfiles(params: {
  baseUrl?: string;
  timeoutMs?: number;
  signal?: AbortSignal;
}) {
  try {
    return {
      profiles: await browserSystemProfiles(params.baseUrl, {
        timeoutMs: params.timeoutMs,
        signal: params.signal,
      }),
      unavailableReason: undefined,
    };
  } catch {
    params.signal?.throwIfAborted();
    return {
      profiles: [],
      unavailableReason:
        "System profile discovery failed; retry action=profiles after browser control is available.",
    };
  }
}

export async function executeBrowserLifecycleAction({
  action,
  input: params,
  baseUrl,
  profile,
  timeoutMs: toolTimeoutMs,
  signal,
}: {
  action: "doctor" | "status" | "start" | "stop" | "profiles" | "importprofile";
  input: Record<string, unknown>;
  baseUrl?: string;
  profile?: string;
  timeoutMs?: number;
  signal?: AbortSignal;
}): Promise<AgentToolResult<unknown>> {
  const readBrowserStatus = async () =>
    await browserStatus(baseUrl, {
      profile,
      timeoutMs: toolTimeoutMs,
      signal,
    });
  switch (action) {
    case "doctor":
      return jsonResult(await browserDoctor(baseUrl, { profile, signal }));
    case "status":
      return jsonResult(await readBrowserStatus());
    case "start":
    case "stop": {
      const updateBrowser = action === "start" ? browserStart : browserStop;
      await updateBrowser(baseUrl, { profile, timeoutMs: toolTimeoutMs, signal });
      return jsonResult(await readBrowserStatus());
    }
    case "profiles": {
      const { profiles: systemProfiles, unavailableReason: systemProfilesUnavailable } =
        await readHostSystemProfiles({ baseUrl, timeoutMs: toolTimeoutMs, signal });
      return jsonResult({
        profiles: await browserProfiles(baseUrl, {
          timeoutMs: toolTimeoutMs,
          signal,
        }),
        systemProfiles,
        ...(systemProfilesUnavailable ? { systemProfilesUnavailable } : {}),
      });
    }
    case "importprofile": {
      const domains = parseSystemProfileDomains(params.domains);
      return jsonResult(
        await browserImportProfile(baseUrl, {
          browser: normalizeOptionalString(params.browser) ?? "chrome",
          systemProfile: normalizeOptionalString(params.systemProfile) ?? "Default",
          into: normalizeOptionalString(params.into) ?? "imported",
          domains,
          signal,
        }),
      );
    }
    default:
      throw new Error(`Unknown action: ${String(action)}`);
  }
}
