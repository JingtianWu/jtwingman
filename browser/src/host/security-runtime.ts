export {
  pathExistsSync,
  pathScope,
  resolveExistingPathsWithinRoot,
  resolveStrictExistingPathsWithinRoot,
  sanitizeUntrustedFileName,
} from "@openclaw/fs-safe/advanced";
export { extractErrorCode } from "./packages/normalization-core/src/error-coercion.js";
export { formatErrorMessage } from "./src/infra/errors.js";
export { root, writeExternalFileWithinRoot } from "./src/infra/fs-safe.js";
export { normalizeHostname } from "./src/infra/net/hostname.js";
export { hasProxyEnvConfigured } from "./src/infra/net/proxy-env.js";
export {
  SsrFBlockedError,
  isPrivateNetworkAllowedByPolicy,
  matchesHostnameAllowlist,
  resolvePinnedHostnameWithPolicy,
} from "./src/infra/net/ssrf.js";
export type { LookupFn, SsrFPolicy } from "./src/infra/net/ssrf.js";
export { ensurePortAvailable } from "./src/infra/ports.js";
export {
  truncateSanitizedExternalContent,
  wrapExternalContent,
} from "./src/security/external-content.js";
export { safeEqualSecret } from "./src/security/secret-equal.js";
