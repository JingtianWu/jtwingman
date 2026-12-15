// Normalizes error objects for codes, names, messages, and redacted logs.
import {
  extractErrorCode,
  formatErrorMessage as formatSharedErrorMessage,
} from "../../packages/normalization-core/src/error-coercion.js";

export function readErrorCause(error: unknown): unknown {
  if (!error || typeof error !== "object") {
    return undefined;
  }
  // SAFETY: The object guard permits direct optional cause access without coercion.
  return (error as { cause?: unknown }).cause;
}
import { redactSensitiveText } from "../logging/redact.js";
export {
  extractErrorCode,
  readErrorName,
} from "../../packages/normalization-core/src/error-coercion.js";
export { isErrno } from "./errno.js";

export function formatUncaughtError(err: unknown): string {
  if (extractErrorCode(err) === "INVALID_CONFIG") {
    return formatErrorMessage(err);
  }
  if (err instanceof Error) {
    const stack = err.stack ?? err.message ?? err.name;
    return redactSensitiveText(stack);
  }
  return formatErrorMessage(err);
}

export function formatErrorMessage(err: unknown): string {
  return formatSharedErrorMessage(err, { redact: redactSensitiveText });
}

export { toErrorObject } from "../../packages/normalization-core/src/error-coercion.js";
