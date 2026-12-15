import type { ChildProcess } from "node:child_process";
import { constants as osConstants } from "node:os";
import process from "node:process";
import { getFileLockProcessStartTime } from "../shared/pid-alive.js";
import { isChildProcessTreeAlive } from "./child-process-tree.js";
import { COMMAND_PROCESS_TREE_KILL_GRACE_MS } from "./exec-spawn.js";
import { killProcessTree as terminateProcessTree } from "./kill-tree.js";

type TerminationChild = Pick<ChildProcess, "pid" | "exitCode" | "signalCode" | "once">;

export function createCommandTerminationController(params: {
  child: TerminationChild;
  /** Remote process identity arrives before a pending termination can target its tree. */
  spawned?: Promise<void>;
  cancelController: AbortController;
  baseEnv?: NodeJS.ProcessEnv;
  env?: NodeJS.ProcessEnv;
  processTree?: { mode: "graceful" } | { mode: "force" };
  killGraceMs: number;
  killSignal?: NodeJS.Signals | number;
  isChildExited: () => boolean;
  isCommandSettled: () => boolean;
}): {
  terminate: () => boolean;
  settle: () => Promise<"normal" | "cooperative" | "forced" | "uncertain">;
} {
  let processTreeSettlement: Promise<void> | undefined;
  let cleanup: "normal" | "cooperative" | "forced" | "uncertain" = "normal";
  const readOriginalStart = () =>
    params.processTree && params.child.pid ? getFileLockProcessStartTime(params.child.pid) : null;
  let awaitingSpawn = params.spawned !== undefined;
  let terminateWhenSpawned = false;
  let originalStart = awaitingSpawn ? null : readOriginalStart();

  const isDirectChildAlive = () =>
    !params.isChildExited() && params.child.exitCode == null && params.child.signalCode == null;

  const terminate = (): boolean => {
    if (awaitingSpawn) {
      terminateWhenSpawned = true;
      return false;
    }
    const childPid = params.child.pid;
    const directChildAlive = isDirectChildAlive();
    if (params.processTree && typeof childPid === "number") {
      const force =
        params.processTree.mode === "force" ||
        params.killSignal === "SIGKILL" ||
        params.killSignal === osConstants.signals.SIGKILL;
      if (processTreeSettlement) {
        return !force;
      }
      const groupAlive = () => isChildProcessTreeAlive({ pid: childPid });
      const forceAndObserve = async () => {
        const start = getFileLockProcessStartTime(childPid);
        if (start !== null && start !== originalStart) {
          cleanup = "uncertain";
          if (isDirectChildAlive()) {
            params.cancelController.abort();
          }
          return;
        }
        cleanup = "forced";
        terminateProcessTree(childPid, { force: true, detached: true });
        const deadline = Date.now() + COMMAND_PROCESS_TREE_KILL_GRACE_MS;
        // Signal delivery is not exit. Observe only this group; never re-signal a retired PID.
        while (groupAlive()) {
          const currentStart = getFileLockProcessStartTime(childPid);
          const remaining = deadline - Date.now();
          if (currentStart !== null && currentStart !== originalStart) {
            cleanup = "uncertain";
            return;
          }
          if (remaining <= 0) {
            cleanup = groupAlive() ? "uncertain" : "forced";
            return;
          }
          await new Promise<void>((resolve) => {
            setTimeout(resolve, Math.min(25, remaining));
          });
        }
      };
      // A timeout signal is policy, not evidence of forced cleanup. Once the
      // root and its group are gone, do not signal or relabel that normal exit.
      if (!directChildAlive && !groupAlive()) {
        return false;
      }
      if (force) {
        processTreeSettlement = forceAndObserve();
        return false;
      }
      cleanup = "cooperative";
      try {
        process.kill(-childPid, params.killSignal ?? "SIGTERM");
      } catch (error) {
        // SAFETY: Node's kill error carries errno; retain failed sends until group exit is observed.
        if ((error as NodeJS.ErrnoException).code !== "ESRCH") {
          cleanup = "uncertain";
        }
      }
      processTreeSettlement = new Promise<void>((resolve) => {
        const deadline = Date.now() + params.killGraceMs;
        const check = () => {
          if (!groupAlive()) {
            cleanup = "cooperative";
            resolve();
            return;
          }
          if (Date.now() < deadline) {
            setTimeout(check, Math.min(25, deadline - Date.now()));
            return;
          }
          void forceAndObserve().then(resolve);
        };
        check();
      });
      return true;
    }
    return false;
  };

  const settle = async (): Promise<"normal" | "cooperative" | "forced" | "uncertain"> => {
    await processTreeSettlement;
    return cleanup;
  };

  if (params.spawned) {
    void params.spawned.then(
      () => {
        originalStart = readOriginalStart();
        awaitingSpawn = false;
        if (terminateWhenSpawned && !terminate()) {
          params.cancelController.abort();
        }
      },
      () => {
        awaitingSpawn = false;
      },
    );
  }
  return { terminate, settle };
}
