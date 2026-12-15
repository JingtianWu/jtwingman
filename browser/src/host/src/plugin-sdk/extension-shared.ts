// Extension shared helpers expose cross-plugin runtime utilities that remain SDK-safe.
import { createDeferredCore } from "../shared/deferred.js";

/** Creates a promise with externally controlled resolve/reject hooks for async handoff code. */
export function createDeferred<T>() {
  return createDeferredCore<T>();
}
