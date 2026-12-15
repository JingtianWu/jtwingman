import { AsyncLocalStorage } from "node:async_hooks";
import { resolveGlobalSingleton } from "../../shared/global-singleton.js";

// Host runtime and plugin SDK chunks must retain the same request-owned fence.
const requestAuthority = resolveGlobalSingleton(
  Symbol.for("jt.guardedFetchRequestAuthority"),
  () => new AsyncLocalStorage<() => void>(),
);

/** Capture before transport preparation so redirects retain the original caller. */
export function captureGuardedFetchRequestAuthority(): (() => void) | undefined {
  return requestAuthority.getStore();
}
