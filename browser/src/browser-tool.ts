import { createBrowserToolDefinition } from "./browser-tool-description.js";
import { executeBrowserTabAction } from "./browser-tool-dispatch.js";
import { createBrowserToolSessionTabs } from "./browser-tool-session-tabs.js";
import { executeBrowserLifecycleAction } from "./browser-tool.lifecycle.js";
import { resolveBrowserBaseUrl, resolveBrowserToolTimeoutMs } from "./browser-tool.routing.js";
import {
  type AnyAgentTool,
  type browserAct,
  type BrowserToolCapabilities,
  getRuntimeConfig,
  getBrowserProfileCapabilities,
  readPositiveIntegerParam,
  readStringParam,
  resolveBrowserConfig,
  resolveProfile,
  touchSessionBrowserTab,
  trackSessionBrowserTab,
  untrackSessionBrowserTab,
} from "./browser-tool.runtime.js";

const LEGACY_BROWSER_ACT_REQUEST_KEYS = [
  "kind",
  "actions",
  "stopOnError",
  "targetId",
  "ref",
  "doubleClick",
  "button",
  "modifiers",
  "x",
  "y",
  "text",
  "submit",
  "slowly",
  "key",
  "delayMs",
  "startRef",
  "endRef",
  "values",
  "fields",
  "width",
  "height",
  "timeMs",
  "textGone",
  "selector",
  "url",
  "loadState",
  "fn",
  "timeoutMs",
] as const;

function readActRequestParam(params: Record<string, unknown>) {
  const requestParam = params.request;
  const nestedRequest =
    requestParam && typeof requestParam === "object"
      ? { ...(requestParam as Record<string, unknown>) }
      : undefined;
  if (!nestedRequest && !readStringParam(params, "kind")) {
    return undefined;
  }
  const request = nestedRequest ?? {};
  const hasMismatchedKind =
    typeof request.kind === "string" &&
    typeof params.kind === "string" &&
    request.kind !== params.kind;
  for (const key of LEGACY_BROWSER_ACT_REQUEST_KEYS) {
    if (Object.hasOwn(request, key) || !Object.hasOwn(params, key)) {
      continue;
    }
    // Only tab scope can cross mismatched kinds; action-specific flattened
    // fields would corrupt an explicit nested request.
    if (hasMismatchedKind && key !== "targetId") {
      continue;
    }
    request[key] = params[key];
  }
  return request as Parameters<typeof browserAct>[1];
}

function readToolTimeoutMs(params: Record<string, unknown>) {
  return readPositiveIntegerParam(params, "timeoutMs", {
    message: "timeoutMs must be a positive integer.",
  });
}

export function createBrowserTool(opts?: {
  agentSessionKey?: string;
  toolCapabilities?: BrowserToolCapabilities;
}): AnyAgentTool {
  const { capabilities, metadata } = createBrowserToolDefinition(opts, getRuntimeConfig);
  return {
    ...metadata,
    execute: async (_toolCallId, args, signal) => {
      const params = args as Record<string, unknown>;
      const action = readStringParam(params, "action", { required: true });
      if (!capabilities.actions.some((candidate) => candidate === action)) {
        throw new Error(
          `browser action ${JSON.stringify(action)} is unavailable for this run; use an available action such as snapshot.`,
        );
      }
      const requestedProfile = readStringParam(params, "profile");
      const requestedTimeoutMs = readToolTimeoutMs(params);
      const runtimeConfig = getRuntimeConfig();
      const resolvedBrowser = resolveBrowserConfig(runtimeConfig.browser);
      const effectiveProfile = requestedProfile ?? resolvedBrowser.defaultProfile;
      const resolvedProfile = resolveProfile(resolvedBrowser, effectiveProfile);
      const profileCapabilities = resolvedProfile
        ? getBrowserProfileCapabilities(resolvedProfile)
        : undefined;
      const profile = profileCapabilities?.usesChromeMcp ? effectiveProfile : requestedProfile;
      const isUserBrowserProfile = profileCapabilities?.usesChromeMcp === true;
      const baseUrl = resolveBrowserBaseUrl();
      if (isUserBrowserProfile && ["requests", "errors", "text", "emulate"].includes(action)) {
        throw new Error(
          `action=${action} is not supported for existing-session profiles; use action=snapshot to inspect this page, or select a managed browser profile for ${action}.`,
        );
      }
      const toolTimeoutMs = resolveBrowserToolTimeoutMs({
        requestedTimeoutMs,
        action,
        isUserBrowserProfile,
        usesPersistentPlaywright: profileCapabilities?.usesPersistentPlaywright === true,
        resolvedBrowser,
      });
      const sessionTabs = createBrowserToolSessionTabs({
        sessionKey: opts?.agentSessionKey,
        requestedProfile: profile,
        defaultProfile: resolvedBrowser.defaultProfile,
        baseUrl,
        registry: { touchSessionBrowserTab, trackSessionBrowserTab, untrackSessionBrowserTab },
      });
      switch (action) {
        case "doctor":
        case "status":
        case "start":
        case "stop":
        case "profiles":
        case "importprofile":
          return await executeBrowserLifecycleAction({
            action,
            input: params,
            baseUrl,
            profile,
            timeoutMs: toolTimeoutMs,
            signal,
          });
        default:
          break;
      }
      return await executeBrowserTabAction({
        action,
        actRequest: action === "act" ? readActRequestParam(params) : undefined,
        params,
        baseUrl,
        profile,
        sessionTabs,
        capabilities,
        isUserBrowserProfile,
        toolTimeoutMs,
        requestedTimeoutMs,
        signal,
      });
    },
  };
}
