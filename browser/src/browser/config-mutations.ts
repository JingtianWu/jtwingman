import { isDeepStrictEqual } from "node:util";
import type { BrowserProfileConfig } from "#host/config-contracts";
import { mutateConfigFile } from "#host/config-mutation";
import { formatErrorMessage } from "#host/security-runtime";
import { deriveDefaultBrowserCdpPortRange } from "../config/port-defaults.js";
import { assertCdpEndpointAllowed } from "./cdp.helpers.js";
import {
  getOwnBrowserProfile,
  resolveBrowserConfig,
  type ResolvedBrowserConfig,
} from "./config.js";
import {
  BrowserConflictError,
  BrowserResourceExhaustedError,
  BrowserValidationError,
} from "./errors.js";
import { allocateCdpPort, getUsedPorts } from "./profiles.js";

const cdpPortRange = (resolved: {
  controlPort: number;
  cdpPortRangeStart?: number;
  cdpPortRangeEnd?: number;
}): { start: number; end: number } => {
  const start = resolved.cdpPortRangeStart;
  const end = resolved.cdpPortRangeEnd;
  if (
    typeof start === "number" &&
    Number.isInteger(start) &&
    typeof end === "number" &&
    Number.isInteger(end) &&
    start > 0 &&
    end >= start &&
    end <= 65535
  ) {
    return { start, end };
  }

  return deriveDefaultBrowserCdpPortRange(resolved.controlPort);
};

export async function createBrowserProfileConfig(params: {
  name: string;
  resolved: ResolvedBrowserConfig;
  parsedCdpUrl?: string;
  userDataDir?: string;
  driver?: "jt" | "existing-session";
}): Promise<BrowserProfileConfig | undefined> {
  const mutation = await mutateConfigFile<BrowserProfileConfig>({
    mutate: async (draft) => {
      const latestResolved = resolveBrowserConfig({
        ...params.resolved,
        ...draft.browser,
        profiles: draft.browser?.profiles ?? params.resolved.profiles,
      });
      const latestProfileSource = latestResolved;
      const latestProfiles = draft.browser?.profiles ?? {};
      if (
        getOwnBrowserProfile(latestProfiles, params.name) ||
        getOwnBrowserProfile(latestProfileSource.profiles, params.name)
      ) {
        throw new BrowserConflictError(`profile "${params.name}" already exists`);
      }

      let nextProfileConfig: BrowserProfileConfig;
      if (params.parsedCdpUrl) {
        try {
          await assertCdpEndpointAllowed(params.parsedCdpUrl, latestResolved.ssrfPolicy);
        } catch (err) {
          throw new BrowserValidationError(formatErrorMessage(err));
        }
        nextProfileConfig = {
          cdpUrl: params.parsedCdpUrl,
          ...(params.driver ? { driver: params.driver } : {}),
          ...(params.driver === "existing-session" ? { attachOnly: true } : {}),
        };
      } else if (params.driver === "existing-session") {
        nextProfileConfig = {
          driver: params.driver,
          attachOnly: true,
          ...(params.userDataDir ? { userDataDir: params.userDataDir } : {}),
        };
      } else {
        const usedPorts = getUsedPorts(latestProfileSource.profiles);
        const range = cdpPortRange({
          controlPort: params.resolved.controlPort,
          cdpPortRangeStart: params.resolved.cdpPortRangeStart,
          cdpPortRangeEnd: params.resolved.cdpPortRangeEnd,
        });
        const cdpPort = allocateCdpPort(usedPorts, range);
        if (cdpPort === null) {
          throw new BrowserResourceExhaustedError("no available CDP ports in range");
        }
        nextProfileConfig = {
          cdpPort,
          ...(params.driver ? { driver: params.driver } : {}),
        };
      }

      draft.browser = {
        ...draft.browser,
        profiles: {
          ...draft.browser?.profiles,
          [params.name]: nextProfileConfig,
        },
      };
      return nextProfileConfig;
    },
  });
  return mutation.result;
}

/** Delete the exact persisted browser profile definition captured by the caller. */
export async function deleteBrowserProfileConfig(params: {
  name: string;
  expected: BrowserProfileConfig;
}): Promise<void> {
  await mutateConfigFile({
    mutate: (draft) => {
      if (draft.browser?.defaultProfile === params.name) {
        throw new BrowserValidationError(
          `cannot delete the default profile "${params.name}"; change browser.defaultProfile first`,
        );
      }
      const currentProfile = getOwnBrowserProfile(draft.browser?.profiles, params.name);
      if (!isDeepStrictEqual(currentProfile, params.expected)) {
        throw new BrowserConflictError(
          `profile "${params.name}" changed while deletion was pending; retry the delete request`,
        );
      }
      const { [params.name]: _removed, ...remainingProfiles } = draft.browser?.profiles ?? {};
      draft.browser = {
        ...draft.browser,
        profiles: remainingProfiles,
      };
    },
  });
}

/** Make one persisted managed profile the default for future browser calls. */
export async function setDefaultBrowserProfile(name: string): Promise<void> {
  await mutateConfigFile({
    mutate: (draft) => {
      if (!getOwnBrowserProfile(draft.browser?.profiles, name)) {
        throw new BrowserValidationError(`profile "${name}" does not exist`);
      }
      draft.browser = {
        ...draft.browser,
        defaultProfile: name,
      };
    },
  });
}
