/** Browser tool screenshot capture. */
import type { AgentToolResult } from "#host/agent-core";
import {
  browserScreenshotAction,
  imageResultFromFile,
  readStringParam,
  readStringValue,
} from "./browser-tool.runtime.js";
import { DEFAULT_BROWSER_SCREENSHOT_TIMEOUT_MS } from "./browser/constants.js";

export async function executeScreenshotAction({
  input: params,
  baseUrl,
  profile,
  requestedTimeoutMs,
  signal,
  onTabActivity,
}: {
  input: Record<string, unknown>;
  baseUrl?: string;
  profile?: string;
  requestedTimeoutMs?: number;
  signal?: AbortSignal;
  onTabActivity: (targetId: string | undefined) => void | Promise<void>;
}): Promise<AgentToolResult<unknown>> {
  const targetId = readStringParam(params, "targetId");
  const type = params.type === "jpeg" ? "jpeg" : "png";
  const result = await browserScreenshotAction(baseUrl, {
    targetId,
    fullPage: Boolean(params.fullPage),
    ref: readStringParam(params, "ref"),
    element: readStringParam(params, "element"),
    type,
    labels: typeof params.labels === "boolean" ? params.labels : undefined,
    timeoutMs: requestedTimeoutMs ?? DEFAULT_BROWSER_SCREENSHOT_TIMEOUT_MS,
    profile,
    signal,
  });
  await onTabActivity(readStringValue(result.targetId) ?? targetId);
  return await imageResultFromFile({
    label: "browser:screenshot",
    path: result.path,
    details: result,
  });
}
