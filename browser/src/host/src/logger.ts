// Process-level log helpers, routed to the browser service's logger.
import { createSubsystemLogger } from "./logging/subsystem.js";

const log = createSubsystemLogger("browser");

export function logWarn(message: string) {
  log.warn(message);
}

export function logError(message: string) {
  log.error(message);
}

export function logDebug(message: string) {
  log.debug(message);
}
