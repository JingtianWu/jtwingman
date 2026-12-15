/**
 * Browser HTTP auth helpers.
 *
 * Validates the browser-control bearer token with constant-time comparison
 * against resolved control auth.
 */
import type { IncomingMessage } from "node:http";
import { safeEqualSecret } from "#host/security-runtime";
import { normalizeLowercaseStringOrEmpty } from "#host/string-coerce-runtime";

function firstHeaderValue(value: string | string[] | undefined): string {
  return Array.isArray(value) ? (value[0] ?? "") : (value ?? "");
}

function parseBearerToken(authorization: string): string | undefined {
  if (!normalizeLowercaseStringOrEmpty(authorization).startsWith("bearer ")) {
    return undefined;
  }
  const token = authorization.slice(7).trim();
  return token || undefined;
}

/** Return true when request headers satisfy browser-control auth. */
export function isAuthorizedBrowserRequest(
  req: IncomingMessage,
  auth: { token?: string },
): boolean {
  const authorization = firstHeaderValue(req.headers.authorization).trim();

  if (auth.token) {
    const bearer = parseBearerToken(authorization);
    if (bearer && safeEqualSecret(bearer, auth.token)) {
      return true;
    }
  }

  return false;
}
