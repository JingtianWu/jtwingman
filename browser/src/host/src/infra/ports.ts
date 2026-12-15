// Checks port usage before a listener binds.
import { isErrno } from "./errors.js";
import { tryListenOnPort } from "./ports-probe.js";

class PortInUseError extends Error {
  port: number;
  details?: string;

  constructor(port: number, details?: string) {
    super(`Port ${port} is already in use.`);
    this.name = "PortInUseError";
    this.port = port;
    this.details = details;
  }
}

/** Probes Node's wildcard bind by default; callers may scope checks to their owned interface. */
export async function ensurePortAvailable(
  port: number,
  host?: string,
  signal?: AbortSignal,
): Promise<void> {
  // Detect EADDRINUSE early with a friendly message.
  try {
    const probe = { port, ...(host ? { host } : {}), ...(signal ? { signal } : {}) };
    await tryListenOnPort(probe);
  } catch (err) {
    if (isErrno(err) && err.code === "EADDRINUSE") {
      throw new PortInUseError(port);
    }
    throw err;
  }
}
