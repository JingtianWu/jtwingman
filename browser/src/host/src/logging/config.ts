// Reads the service's logging settings without failing log calls.
import type { ServiceConfig } from "../../config-contracts.js";
import { getRuntimeConfig } from "../config/service-config.js";

/** The `logging` settings, or none when the settings file is missing or invalid. */
export function readLoggingConfig(): ServiceConfig["logging"] {
  try {
    return getRuntimeConfig().logging;
  } catch {
    return undefined;
  }
}
