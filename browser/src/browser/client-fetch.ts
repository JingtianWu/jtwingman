/**
 * Browser control client transport.
 *
 * Sends requests to the in-process dispatcher, adding operator-facing diagnostics.
 */
import { extractErrorCode, formatErrorMessage, toErrorObject } from "#host/error-runtime";
import { resolveTimerTimeoutMs } from "#host/number-runtime";
import { getRuntimeConfig } from "#host/runtime-config-snapshot";
import {
  normalizeOptionalString,
  normalizeLowercaseStringOrEmpty,
} from "#host/string-coerce-runtime";
import { resolveBrowserConfig, resolveProfile } from "./config.js";
import {
  BROWSER_ACT_ERROR_CODES,
  parseBrowserErrorPayload,
  type BrowserActErrorCode,
  type BrowserErrorPayload,
  type BrowserErrorMetadata,
} from "./errors.js";
import { resolveBrowserRateLimitMessage } from "./rate-limit-message.js";

// Application-level error from the browser control service (service is reachable
// but returned an error response). Must NOT be wrapped with "Can't reach ..." messaging.
export class BrowserServiceError extends Error {
  readonly status?: number;
  readonly code?: BrowserActErrorCode;
  readonly unrecognizedCode?: true;
  readonly reason?: BrowserErrorMetadata["reason"];

  constructor(message: string, metadata?: BrowserErrorPayload, status?: number) {
    super(message);
    this.name = "BrowserServiceError";
    this.status = status;
    this.code = metadata?.code;
    this.unrecognizedCode = metadata?.unrecognizedCode;
    this.reason = metadata && "reason" in metadata ? metadata.reason : undefined;
  }
}

function browserServiceErrorFromPayload(
  value: unknown,
  fallback: string,
  status?: number,
): BrowserServiceError {
  const parsed = parseBrowserErrorPayload(value);
  const message = parsed?.error ?? fallback;
  const modelHint =
    parsed?.code === BROWSER_ACT_ERROR_CODES.operationFailed && status !== 401
      ? undefined
      : resolveBrowserServiceModelHint(message, status);
  return new BrowserServiceError(
    modelHint ? appendBrowserToolModelHint(message, modelHint) : message,
    parsed ?? undefined,
    status,
  );
}

const BROWSER_TOOL_PERSISTENT_MODEL_HINT =
  "Do NOT retry the browser tool — it will keep failing. " +
  "Use an alternative approach or inform the user that the browser is currently unavailable.";
const BROWSER_TOOL_TRANSIENT_MODEL_HINT =
  "This may be a transient browser error. Retry the browser tool once. " +
  "If the same error persists, use an alternative approach or inform the user that the browser is currently unavailable.";

// Retry history already lives in the model transcript. Keep this classifier stateless so one
// session's transient failure cannot suppress browser retries in another session.
const BROWSER_TRANSIENT_NETWORK_ERROR_RE =
  /\b(?:ECONNRESET|ECONNABORTED|ENETRESET|ETIMEDOUT|EPIPE|EHOSTUNREACH|ENETUNREACH|EAI_AGAIN|UND_ERR_(?:CONNECT_TIMEOUT|HEADERS_TIMEOUT|BODY_TIMEOUT|SOCKET))\b|fetch failed|network error|other side closed|socket (?:hang up|terminated)|connection (?:reset|aborted|timed out)/i;
const BROWSER_PERSISTENT_FAILURE_RE =
  /\bECONNREFUSED\b|connection refused|browser control (?:is )?(?:disabled|not enabled)|invalid (?:auth|authentication|credentials|password|token)|authentication (?:failed|required)|unauthorized/i;

type BrowserControlOwnership = "local-managed" | "external-browser" | "unknown";

function resolveDispatcherBrowserControlOwnership(url: string): BrowserControlOwnership {
  try {
    const cfg = getRuntimeConfig();
    const resolved = resolveBrowserConfig(cfg?.browser);
    const parsed = new URL(url, "http://localhost");
    const requestedProfile = parsed.searchParams.get("profile")?.trim();
    const profile = resolveProfile(resolved, requestedProfile || resolved.defaultProfile);
    if (!profile) {
      return "unknown";
    }
    return profile.driver === "jt" && profile.cdpIsLoopback && !profile.attachOnly
      ? "local-managed"
      : "external-browser";
  } catch {
    return "unknown";
  }
}

function resolveBrowserFetchOperatorHint(opts?: { ownership?: BrowserControlOwnership }): string {
  if (opts?.ownership === "external-browser") {
    return (
      "The browser profile is external to JT; make sure its browser/CDP endpoint " +
      "is running and reachable. Restarting JT will not launch it."
    );
  }
  return "Run the browser tool's doctor action and check JT's log.";
}

function normalizeErrorMessage(err: unknown): string {
  const message = err instanceof Error ? normalizeOptionalString(err.message) : undefined;
  if (message) {
    return message;
  }
  return String(err);
}

function appendBrowserToolModelHint(message: string, hint: string): string {
  const messageWithoutHints = message
    .replaceAll(BROWSER_TOOL_PERSISTENT_MODEL_HINT, "")
    .replaceAll(BROWSER_TOOL_TRANSIENT_MODEL_HINT, "")
    .trim();
  return `${messageWithoutHints} ${hint}`;
}

type BrowserFetchFailureKind = "timeout" | "aborted" | "transient-network" | "persistent";

function classifyBrowserFetchFailure(err: unknown): BrowserFetchFailureKind {
  const directCode = extractErrorCode(err);
  const formatted = formatErrorMessage(err);
  const detail = directCode ? `${formatted} | ${directCode}` : formatted;
  const detailLower = normalizeLowercaseStringOrEmpty(detail);
  const nameLower = err instanceof Error ? normalizeLowercaseStringOrEmpty(err.name) : "";
  if (nameLower === "aborterror") {
    return "aborted";
  }
  if (BROWSER_PERSISTENT_FAILURE_RE.test(detail)) {
    return "persistent";
  }
  const looksLikeTimeout =
    nameLower.includes("timeout") ||
    detailLower.includes("timed out") ||
    detailLower.includes("timeout");
  if (looksLikeTimeout) {
    return "timeout";
  }
  if (BROWSER_TRANSIENT_NETWORK_ERROR_RE.test(detail)) {
    return "transient-network";
  }
  const looksLikeAbort =
    detailLower.includes("aborterror") ||
    detailLower.includes("aborted") ||
    detailLower.includes("abort") ||
    detailLower.includes("cancelled") ||
    detailLower.includes("canceled");
  return looksLikeAbort ? "aborted" : "persistent";
}

function isPersistentBrowserServiceFailure(message: string, status: number | undefined): boolean {
  return status === 401 || BROWSER_PERSISTENT_FAILURE_RE.test(message);
}

function resolveBrowserServiceModelHint(
  message: string,
  status: number | undefined,
): string | undefined {
  if (message.includes(BROWSER_TOOL_PERSISTENT_MODEL_HINT)) {
    return BROWSER_TOOL_PERSISTENT_MODEL_HINT;
  }
  if (message.includes(BROWSER_TOOL_TRANSIENT_MODEL_HINT)) {
    return BROWSER_TOOL_TRANSIENT_MODEL_HINT;
  }
  if (isPersistentBrowserServiceFailure(message, status)) {
    return BROWSER_TOOL_PERSISTENT_MODEL_HINT;
  }
  if (status === 408 || status === 504) {
    return BROWSER_TOOL_TRANSIENT_MODEL_HINT;
  }
  if (status === undefined || status < 500 || status > 599) {
    return undefined;
  }
  const kind = classifyBrowserFetchFailure(new Error(message));
  return kind === "timeout" || kind === "transient-network"
    ? BROWSER_TOOL_TRANSIENT_MODEL_HINT
    : undefined;
}

function resolveBrowserToolModelHint(kind: BrowserFetchFailureKind): string | undefined {
  if (kind === "timeout" || kind === "transient-network") {
    return BROWSER_TOOL_TRANSIENT_MODEL_HINT;
  }
  return kind === "persistent" ? BROWSER_TOOL_PERSISTENT_MODEL_HINT : undefined;
}

function enhanceDispatcherPathError(url: string, err: unknown): Error {
  const msg = normalizeErrorMessage(err);
  const kind = classifyBrowserFetchFailure(err);
  const ownership = resolveDispatcherBrowserControlOwnership(url);
  const operatorHint = resolveBrowserFetchOperatorHint({ ownership });
  const modelHint = resolveBrowserToolModelHint(kind);
  const suffix = modelHint ? `${operatorHint} ${modelHint}` : operatorHint;
  const normalized = msg.endsWith(".") ? msg : `${msg}.`;
  return new Error(`${normalized} ${suffix}`, err instanceof Error ? { cause: err } : undefined);
}

function createBrowserRequestAbort(upstreamSignal?: AbortSignal | null) {
  const controller = new AbortController();
  const abort = () => controller.abort(upstreamSignal?.reason);
  if (upstreamSignal?.aborted) {
    abort();
  } else {
    upstreamSignal?.addEventListener("abort", abort, { once: true });
  }
  return {
    controller,
    signal: controller.signal,
    dispose: () => upstreamSignal?.removeEventListener("abort", abort),
  };
}

/** Fetch JSON from browser control through the local dispatcher. */
export async function fetchBrowserJson<T>(
  url: string,
  init?: RequestInit & { timeoutMs?: number },
): Promise<T> {
  const timeoutMs = resolveTimerTimeoutMs(init?.timeoutMs, 5000);
  try {
    const { dispatchBrowserControlRequest } = await import("./local-dispatch.runtime.js");
    const parsed = new URL(url, "http://localhost");
    const query: Record<string, unknown> = {};
    for (const [key, value] of parsed.searchParams.entries()) {
      query[key] = value;
    }
    let body = init?.body;
    if (typeof body === "string") {
      try {
        body = JSON.parse(body);
      } catch {
        // keep as string
      }
    }

    const abort = createBrowserRequestAbort(init?.signal);
    const { controller: abortCtrl, signal } = abort;

    let abortListener: (() => void) | undefined;
    const abortPromise: Promise<never> = signal.aborted
      ? Promise.reject(toErrorObject(signal.reason ?? new Error("aborted"), "Non-Error rejection"))
      : new Promise((_, reject) => {
          abortListener = () =>
            reject(toErrorObject(signal.reason ?? new Error("aborted"), "Non-Error rejection"));
          signal.addEventListener("abort", abortListener, { once: true });
        });

    let timer: ReturnType<typeof setTimeout> | undefined;
    if (timeoutMs) {
      timer = setTimeout(() => abortCtrl.abort(new Error("timed out")), timeoutMs);
    }

    const dispatchPromise = dispatchBrowserControlRequest({
      method:
        init?.method?.toUpperCase() === "DELETE"
          ? "DELETE"
          : init?.method?.toUpperCase() === "POST"
            ? "POST"
            : "GET",
      path: parsed.pathname,
      query,
      body,
      signal,
    });

    const result = await Promise.race([dispatchPromise, abortPromise]).finally(() => {
      if (timer) {
        clearTimeout(timer);
      }
      if (abortListener) {
        signal.removeEventListener("abort", abortListener);
      }
      abort.dispose();
    });

    if (result.status >= 400) {
      if (result.status === 429) {
        // Do not reflect upstream response text into the error surface (log/agent injection risk)
        throw new BrowserServiceError(
          `${resolveBrowserRateLimitMessage(url)} ${BROWSER_TOOL_PERSISTENT_MODEL_HINT}`,
        );
      }
      throw browserServiceErrorFromPayload(result.body, `HTTP ${result.status}`, result.status);
    }
    return result.body as T;
  } catch (err) {
    if (err instanceof BrowserServiceError) {
      throw err;
    }
    // Dispatcher failures are service-operation failures, not network
    // reachability failures. Keep the original context, but retain anti-retry hints.
    throw enhanceDispatcherPathError(url, err);
  }
}
