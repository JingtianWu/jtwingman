import { spawnSync } from "node:child_process";

const DEFAULT_GRACE_MS = 3000;
const MAX_GRACE_MS = 60_000;
// Keep synchronous cancellation bounded on hosts with unusually large trees.
export type KillProcessTreeOptions = {
  graceMs?: number;
  detached?: boolean;
  force?: boolean;
};

/**
 * Best-effort process-tree termination with graceful shutdown: send SIGTERM to
 * the process group when ownership is known, wait the grace period, then SIGKILL.
 *
 * Group kill (`process.kill(-pid, ...)`) is only used when the PID is verified
 * as its own process group leader, unless `detached: true` is explicitly passed.
 * This prevents accidentally signaling the service's process group when the
 * child shares its parent's group.
 *
 * - `detached: false`: skip group kill unconditionally.
 * - `detached: true`: use group kill unconditionally (trust caller).
 * - `detached` omitted: use group kill only when PID is the group leader.
 */
export function killProcessTree(
  pid: number,
  opts?: KillProcessTreeOptions,
): { force: () => void } | undefined {
  if (!Number.isFinite(pid) || pid <= 0) {
    return undefined;
  }
  const useGroupKill =
    opts?.detached === true || (opts?.detached !== false && isProcessGroupLeader(pid));
  let forceRequested = false;
  const force = () => {
    if (forceRequested) {
      return;
    }
    forceRequested = true;
    if (!isProcessAlive(useGroupKill ? -pid : pid)) {
      return;
    }
    signalProcessTreeUnix(pid, "SIGKILL", useGroupKill);
  };

  if (opts?.force === true) {
    signalProcessTreeUnix(pid, "SIGKILL", useGroupKill);
    return undefined;
  }

  signalProcessTreeUnix(pid, "SIGTERM", useGroupKill);
  const graceMs = normalizeGraceMs(opts?.graceMs);
  const forceTimer = setTimeout(force, graceMs);
  forceTimer.unref();
  return {
    force: () => {
      clearTimeout(forceTimer);
      force();
    },
  };
}

function normalizeGraceMs(value?: number): number {
  if (typeof value !== "number" || !Number.isFinite(value)) {
    return DEFAULT_GRACE_MS;
  }
  return Math.max(0, Math.min(MAX_GRACE_MS, Math.floor(value)));
}

function isProcessAlive(pid: number): boolean {
  try {
    process.kill(pid, 0);
  } catch (error) {
    const code =
      typeof error === "object" && error !== null && "code" in error ? error.code : undefined;
    if (code !== "EPERM") {
      return false;
    }
  }
  return true;
}

function parseProcessGroupId(value: unknown): number | undefined {
  if (typeof value !== "string" || !/^\d+$/.test(value.trim())) {
    return undefined;
  }
  const pgid = Number(value.trim());
  return Number.isSafeInteger(pgid) && pgid > 0 ? pgid : undefined;
}

function readProcessGroupIdFromPs(pid: number): number | undefined {
  try {
    const res = spawnSync("ps", ["-p", String(pid), "-o", "pgid="], {
      encoding: "utf8",
      timeout: 500,
    });
    if (res.error || res.status !== 0) {
      return undefined;
    }
    return parseProcessGroupId(res.stdout);
  } catch {
    return undefined;
  }
}

/** Fail closed to direct-PID signaling when group ownership cannot be proved. */
function isProcessGroupLeader(pid: number): boolean {
  const pgid = readProcessGroupIdFromPs(pid);
  return pgid === pid;
}

function signalProcessTreeUnix(
  pid: number,
  signal: "SIGTERM" | "SIGKILL",
  useGroupKill: boolean,
): void {
  // A selected group remains the only target after its leader exits. Never
  // fall back to its positive PID, which may already be an unrelated process.
  signalUnixTarget(useGroupKill ? -pid : pid, signal);
}

function signalUnixTarget(pid: number, signal: "SIGTERM" | "SIGKILL"): void {
  try {
    process.kill(pid, signal);
  } catch {
    // Already gone or not signalable; remaining exact targets still run.
  }
}
