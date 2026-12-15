// Global Undici dispatcher setup keeps process-wide proxy routing, HTTP/1-only
// enforcement, and long stream timeouts aligned across root fetch imports.
/**
 * Module-level bridge so `resolveDispatcherTimeoutMs` in fetch-guard.ts
 * can read the global dispatcher timeout without relying on Undici's
 * non-public `.options` field.
 */
export let globalUndiciStreamTimeoutMs: number | undefined;
