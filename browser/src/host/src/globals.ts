// Verbose logging follows the browser service's log level.
import { createSubsystemLogger } from "./logging/subsystem.js";

const log = createSubsystemLogger("browser");

export function shouldLogVerbose() {
  return log.isEnabled("debug");
}

/** Plain text: the service logs to stderr for JT's backend, not to a terminal. */
export const danger = (text: string) => text;
