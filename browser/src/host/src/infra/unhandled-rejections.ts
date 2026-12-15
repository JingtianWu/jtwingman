// Installs fatal and transient unhandled rejection/exception handlers.
import process from "node:process";
import { normalizeLowercaseStringOrEmpty } from "../../packages/normalization-core/src/string-coerce.js";
import { isAbortError } from "./abort-signal.js";
import { collectNestedErrorCandidates, extractErrorCodeOrErrno } from "./error-graph-internal.js";
import { extractErrorCode, formatUncaughtError, readErrorCause, readErrorName } from "./errors.js";
import { runFatalErrorHooks } from "./fatal-error-hooks.js";
import { isTransientNetworkError } from "./retryable-network-errors.js";
type UnhandledRejectionHandler = (reason: unknown) => boolean;
// Anchor the handlers Set on globalThis so every copy of this module shares it.
const HANDLERS_GLOBAL_KEY = Symbol.for("jt.unhandledRejection.handlers");

function createErrorHandlerRegistry(globalKey: symbol, failureMessage: string) {
  const g = globalThis as unknown as Record<symbol, Set<UnhandledRejectionHandler>>;
  let handlers = g[globalKey];
  if (!(handlers instanceof Set)) {
    handlers = new Set<UnhandledRejectionHandler>();
    g[globalKey] = handlers;
  }
  return {
    register(handler: UnhandledRejectionHandler): () => void {
      handlers.add(handler);
      return () => {
        handlers.delete(handler);
      };
    },
    isHandled(error: unknown): boolean {
      for (const handler of handlers) {
        try {
          if (handler(error)) {
            return true;
          }
        } catch (err) {
          console.error(failureMessage, err instanceof Error ? (err.stack ?? err.message) : err);
        }
      }
      return false;
    },
  };
}

const rejectionRegistry = createErrorHandlerRegistry(
  HANDLERS_GLOBAL_KEY,
  "[jt-browser] Unhandled rejection handler failed:",
);
const FATAL_ERROR_CODES = new Set([
  "ERR_OUT_OF_MEMORY",
  "ERR_SCRIPT_EXECUTION_TIMEOUT",
  "ERR_WORKER_OUT_OF_MEMORY",
  "ERR_WORKER_UNCAUGHT_EXCEPTION",
  "ERR_WORKER_INITIALIZATION_FAILED",
]);

const INVALID_CONFIG_ERROR_CODE = "INVALID_CONFIG";
const CONFIG_ERROR_CODES = new Set([
  INVALID_CONFIG_ERROR_CODE,
  "MISSING_API_KEY",
  "MISSING_CREDENTIALS",
]);
const EXIT_CONFIG_ERROR = 78;

const TRANSIENT_SQLITE_CODES = new Set([
  "SQLITE_BUSY",
  "SQLITE_CANTOPEN",
  "SQLITE_IOERR",
  "SQLITE_LOCKED",
]);

const TRANSIENT_SQLITE_ERRCODES = new Set([5, 6, 10, 14]);
const TRANSIENT_SQLITE_MESSAGE_CODE_RE =
  /\b(SQLITE_BUSY|SQLITE_CANTOPEN|SQLITE_IOERR|SQLITE_LOCKED)\b/i;

const TRANSIENT_SQLITE_MESSAGE_SNIPPETS = [
  "unable to open database file",
  "database is locked",
  "database table is locked",
  "disk i/o error",
];

function hasSqliteSignal(err: unknown): boolean {
  if (!err || typeof err !== "object") {
    return false;
  }

  const code = extractErrorCode(err);
  if (typeof code === "string") {
    const normalizedCode = code.trim().toUpperCase();
    if (normalizedCode === "ERR_SQLITE_ERROR" || normalizedCode.startsWith("SQLITE_")) {
      return true;
    }
  }

  const name = normalizeLowercaseStringOrEmpty(readErrorName(err));
  if (name.includes("sqlite")) {
    return true;
  }

  const message =
    "message" in err && typeof err.message === "string"
      ? normalizeLowercaseStringOrEmpty(err.message)
      : "";
  return message.includes("sqlite");
}

function extractNumericErrorCode(err: unknown, key: "errno" | "errcode"): number | undefined {
  if (!err || typeof err !== "object") {
    return undefined;
  }
  const value = (err as Record<"errno" | "errcode", unknown>)[key];
  if (typeof value === "number" && Number.isFinite(value)) {
    return value;
  }
  if (typeof value === "string" && value.trim()) {
    const parsed = Number(value.trim());
    return Number.isFinite(parsed) ? parsed : undefined;
  }
  return undefined;
}

function extractErrorCodeWithCause(err: unknown): string | undefined {
  return extractErrorCode(err) || extractErrorCode(readErrorCause(err));
}

function isFatalError(err: unknown): boolean {
  const code = extractErrorCodeWithCause(err);
  return code !== undefined && FATAL_ERROR_CODES.has(code);
}

function isConfigError(err: unknown): boolean {
  const code = extractErrorCodeWithCause(err);
  return code !== undefined && CONFIG_ERROR_CODES.has(code);
}

export function isTransientSqliteError(err: unknown): boolean {
  if (!err) {
    return false;
  }

  for (const candidate of collectNestedErrorCandidates(err)) {
    const code = extractErrorCodeOrErrno(candidate);
    if (code && TRANSIENT_SQLITE_CODES.has(code)) {
      return true;
    }

    if (!hasSqliteSignal(candidate)) {
      continue;
    }

    const sqliteErrcode = extractNumericErrorCode(candidate, "errcode");
    if (sqliteErrcode !== undefined && TRANSIENT_SQLITE_ERRCODES.has(sqliteErrcode)) {
      return true;
    }

    if (!candidate || typeof candidate !== "object") {
      continue;
    }

    const messageParts = [
      (candidate as { message?: unknown }).message,
      (candidate as { errstr?: unknown }).errstr,
    ];
    for (const rawMessage of messageParts) {
      const message = normalizeLowercaseStringOrEmpty(rawMessage);
      if (!message) {
        continue;
      }
      if (TRANSIENT_SQLITE_MESSAGE_CODE_RE.test(message)) {
        return true;
      }
      if (TRANSIENT_SQLITE_MESSAGE_SNIPPETS.some((snippet) => message.includes(snippet))) {
        return true;
      }
    }
  }

  return false;
}

/** Requires watcher evidence so ordinary ENOSPC storage failures remain fatal. */
export function isTransientFileWatchError(err: unknown): boolean {
  if (!err) {
    return false;
  }

  const hasFileWatchSignal = (message: string) =>
    message.includes("inotify") ||
    message.includes("watcher") ||
    message.includes("file watcher") ||
    message.includes("watch limit") ||
    message.includes("max watches");
  const hasFileWatchExhaustionSignal = (message: string) =>
    message.includes("inotify watches") ||
    message.includes("inotify watch") ||
    message.includes("system limit for number of file watchers") ||
    message.includes("watch limit") ||
    message.includes("max watches");

  for (const candidate of collectNestedErrorCandidates(err)) {
    if (!candidate || typeof candidate !== "object") {
      continue;
    }

    const code = extractErrorCodeOrErrno(candidate);
    const rawMessage =
      "message" in candidate && typeof candidate.message === "string" ? candidate.message : "";
    const message = normalizeLowercaseStringOrEmpty(rawMessage);

    // ENOSPC requires both the code AND a watch/inotify message indicator
    // to avoid misclassifying general disk-full errors as transient watcher errors.
    if (code === "ENOSPC") {
      if (hasFileWatchSignal(message)) {
        return true;
      }
      continue;
    }

    // Without an ENOSPC code, only classify explicit watcher resource exhaustion.
    // Generic "file watcher failed" labels can wrap permission/config/runtime failures.
    if (!message) {
      continue;
    }
    if (
      (message.includes("no space left on device") && hasFileWatchSignal(message)) ||
      hasFileWatchExhaustionSignal(message)
    ) {
      return true;
    }
  }

  return false;
}

export function isTransientUnhandledRejectionError(err: unknown): boolean {
  return (
    isTransientNetworkError(err) || isTransientSqliteError(err) || isTransientFileWatchError(err)
  );
}

export function registerUnhandledRejectionHandler(handler: UnhandledRejectionHandler): () => void {
  return rejectionRegistry.register(handler);
}

export function installUnhandledRejectionHandler(): void {
  const exitAfterFatalHooks = (
    reason: string,
    error?: unknown,
    hookReason = reason,
    exitCode = 1,
  ) => {
    for (const message of runFatalErrorHooks({ reason: hookReason, error })) {
      console.error("[jt-browser]", message);
    }
    process.exit(exitCode);
  };

  process.on("unhandledRejection", (reason, _promise) => {
    if (rejectionRegistry.isHandled(reason)) {
      return;
    }

    // Cancellation during shutdown is expected.
    if (isAbortError(reason)) {
      console.warn("[jt-browser] Suppressed AbortError:", formatUncaughtError(reason));
      return;
    }

    if (isFatalError(reason)) {
      console.error("[jt-browser] FATAL unhandled rejection:", formatUncaughtError(reason));
      exitAfterFatalHooks("fatal unhandled rejection", reason, "fatal_unhandled_rejection");
      return;
    }

    if (isConfigError(reason)) {
      console.error(
        "[jt-browser] CONFIGURATION ERROR - requires fix:",
        formatUncaughtError(reason),
      );
      const exitCode =
        extractErrorCodeWithCause(reason) === INVALID_CONFIG_ERROR_CODE ? EXIT_CONFIG_ERROR : 1;
      exitAfterFatalHooks("configuration error", reason, "configuration_error", exitCode);
      return;
    }

    if (isTransientUnhandledRejectionError(reason)) {
      console.warn(
        "[jt-browser] Non-fatal unhandled rejection (continuing):",
        formatUncaughtError(reason),
      );
      return;
    }

    console.error("[jt-browser] Unhandled promise rejection:", formatUncaughtError(reason));
    exitAfterFatalHooks("unhandled rejection", reason, "unhandled_rejection");
  });
}
