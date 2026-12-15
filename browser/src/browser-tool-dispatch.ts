/** Browser tab action dispatch. Execution routing is prepared once by the tool owner. */
import type { AgentToolResult } from "#host/agent-core";
import { asNullableRecord } from "#host/string-coerce-runtime";
import {
  type createBrowserToolSessionTabs,
  stripBrowserOpenInternalMetadata,
} from "./browser-tool-session-tabs.js";
import {
  executeActAction,
  executeConsoleAction,
  executeDownloadAction,
  executeEmulateAction,
  executeDebugLogAction,
  executeTextAction,
  executeTabsAction,
  formatBrowserExternalToolResult,
} from "./browser-tool.actions.js";
import {
  type BrowserToolCapabilities,
  browserAct,
  browserArmDialog,
  browserArmFileChooser,
  browserCloseTab,
  browserFocusTab,
  browserNavigate,
  browserOpenTab,
  browserPdfSave,
  jsonResult,
  normalizeOptionalString,
  readPositiveIntegerParam,
  readStringParam,
  readStringValue,
  resolveExistingUploadPaths,
} from "./browser-tool.runtime.js";
import { executeScreenshotAction } from "./browser-tool.screenshot.js";
import { appendNavigatedPageState, executeSnapshotAction } from "./browser-tool.snapshot.js";
import { parseBrowserNavigationUrl } from "./browser/navigation-guard.js";

function readOptionalTargetAndTimeout(params: Record<string, unknown>) {
  const targetId = normalizeOptionalString(params.targetId);
  const timeoutMs = readPositiveIntegerParam(params, "timeoutMs", {
    message: "timeoutMs must be a positive integer.",
  });
  return { targetId, timeoutMs };
}

function readTargetUrlParam(params: Record<string, unknown>) {
  const targetUrl =
    readStringParam(params, "targetUrl") ??
    readStringParam(params, "url", { required: true, label: "targetUrl" });
  parseBrowserNavigationUrl(targetUrl);
  return targetUrl;
}

/** Run tab actions against the host browser. */
export async function executeBrowserTabAction(context: {
  action: string;
  actRequest?: Parameters<typeof browserAct>[1];
  params: Record<string, unknown>;
  baseUrl?: string;
  profile?: string;
  sessionTabs: ReturnType<typeof createBrowserToolSessionTabs>;
  capabilities: BrowserToolCapabilities;
  isUserBrowserProfile: boolean;
  toolTimeoutMs?: number;
  requestedTimeoutMs?: number;
  signal?: AbortSignal;
}): Promise<AgentToolResult<unknown>> {
  const {
    action,
    params,
    baseUrl,
    profile,
    sessionTabs,
    capabilities,
    isUserBrowserProfile,
    toolTimeoutMs,
    requestedTimeoutMs,
    signal,
  } = context;
  const touchTab = async (targetId: string | undefined) => {
    await sessionTabs.touch(targetId);
  };
  const trackedTabResult = async (result: unknown, targetId?: string) => {
    await touchTab(readStringValue(asNullableRecord(result)?.targetId) ?? targetId);
    return jsonResult(result);
  };
  const actionOptions = { input: params, baseUrl, profile, signal };
  const clientOptions = { profile, timeoutMs: toolTimeoutMs, signal };
  switch (action) {
    case "tabs":
      return await executeTabsAction({
        baseUrl,
        profile,
        timeoutMs: toolTimeoutMs,
        signal,
      });
    case "open": {
      const targetUrl = readTargetUrlParam(params);
      const label = normalizeOptionalString(params.label);
      const opened = await browserOpenTab(baseUrl, targetUrl, {
        ...clientOptions,
        label,
      });
      const closeOpenedTab = async (targetId: string, openedProfile?: string) => {
        await browserCloseTab(baseUrl, targetId, {
          profile: openedProfile,
          timeoutMs: toolTimeoutMs,
        });
      };
      await sessionTabs.trackOpened(opened, closeOpenedTab);
      return formatBrowserExternalToolResult({
        kind: "tabs",
        payload: stripBrowserOpenInternalMetadata(opened),
      });
    }
    case "focus": {
      const targetId = readStringParam(params, "targetId", {
        required: true,
      });
      const result = await browserFocusTab(baseUrl, targetId, clientOptions);
      return await trackedTabResult(result, targetId);
    }
    case "close": {
      const targetId = readStringParam(params, "targetId");
      const result = targetId
        ? await browserCloseTab(baseUrl, targetId, clientOptions)
        : await browserAct(baseUrl, { kind: "close" }, clientOptions);
      await sessionTabs.untrack(readStringValue(asNullableRecord(result)?.targetId) ?? targetId);
      return jsonResult(result);
    }
    case "snapshot":
      return await executeSnapshotAction({
        ...actionOptions,
        onTabActivity: touchTab,
      });
    case "screenshot":
      return await executeScreenshotAction({
        ...actionOptions,
        requestedTimeoutMs,
        onTabActivity: touchTab,
      });
    case "navigate": {
      const targetUrl = readTargetUrlParam(params);
      const targetId = readStringParam(params, "targetId");
      const result = await browserNavigate(baseUrl, {
        url: targetUrl,
        targetId,
        timeoutMs: requestedTimeoutMs,
        profile,
        signal,
      });
      const navigatedTargetId = readStringValue(asNullableRecord(result)?.targetId) ?? targetId;
      await touchTab(navigatedTargetId);
      const formatted = formatBrowserExternalToolResult({
        kind: asNullableRecord(result)?.download ? "download" : "act",
        payload: result,
      });
      // A navigation that resolved to a download leaves the document
      // unchanged, so inline page state would describe the wrong thing.
      if (asNullableRecord(result)?.download) {
        return formatted;
      }
      return await appendNavigatedPageState({
        result: formatted,
        targetId: navigatedTargetId,
        baseUrl,
        profile,
        signal,
      });
    }
    case "console": {
      const result = await executeConsoleAction(actionOptions);
      const targetId = readStringParam(params, "targetId");
      const canonicalTargetId = readStringValue(asNullableRecord(result.details)?.targetId);
      await touchTab(canonicalTargetId ?? targetId);
      return result;
    }
    case "requests":
    case "errors":
    case "text":
    case "emulate": {
      const result =
        action === "requests" || action === "errors"
          ? await executeDebugLogAction(action, actionOptions)
          : await (action === "text" ? executeTextAction : executeEmulateAction)(actionOptions);
      await touchTab(
        readStringValue(asNullableRecord(result.details)?.targetId) ??
          readStringValue(params.targetId),
      );
      return result;
    }
    case "pdf": {
      const targetId = normalizeOptionalString(params.targetId);
      const result = await browserPdfSave(baseUrl, { targetId, profile, signal });
      await touchTab(readStringValue(result.targetId) ?? targetId);
      return {
        content: [{ type: "text" as const, text: `FILE:${result.path}` }],
        details: result,
      };
    }
    case "download":
    case "waitfordownload":
      return await executeDownloadAction({
        ...actionOptions,
        action,
        onTabActivity: touchTab,
      });
    case "upload": {
      const paths = Array.isArray(params.paths) ? params.paths.map((p) => String(p)) : [];
      if (paths.length === 0) {
        throw new Error("paths required");
      }
      const resolvedResult = await resolveExistingUploadPaths({ requestedPaths: paths });
      if (!resolvedResult.ok) {
        throw new Error(resolvedResult.error);
      }
      const ref = readStringParam(params, "ref");
      const inputRef = readStringParam(params, "inputRef");
      const element = readStringParam(params, "element");
      const { targetId, timeoutMs } = readOptionalTargetAndTimeout(params);
      return await trackedTabResult(
        await browserArmFileChooser(baseUrl, {
          paths: resolvedResult.paths,
          ref,
          inputRef,
          element,
          targetId,
          timeoutMs,
          profile,
          signal,
        }),
        targetId,
      );
    }
    case "dialog": {
      const accept = Boolean(params.accept);
      const promptText = readStringValue(params.promptText);
      const dialogId = readStringValue(params.dialogId);
      const { targetId, timeoutMs } = readOptionalTargetAndTimeout(params);
      const request = { accept, promptText, dialogId, targetId, timeoutMs };
      return await trackedTabResult(
        await browserArmDialog(baseUrl, { ...request, profile, signal }),
        targetId,
      );
    }
    case "act": {
      const request = context.actRequest;
      if (!request) {
        throw new Error("request required");
      }
      if (!capabilities.actKinds.some((kind) => kind === request.kind)) {
        throw new Error(
          `browser act kind ${JSON.stringify(request.kind)} is unavailable for this run`,
        );
      }
      return await executeActAction({
        request,
        baseUrl,
        profile,
        usesChromeMcp: isUserBrowserProfile,
        signal,
        onTabActivity: touchTab,
        onTabClose: sessionTabs.untrack,
      });
    }
    default:
      throw new Error(`Unknown action: ${action}`);
  }
}
