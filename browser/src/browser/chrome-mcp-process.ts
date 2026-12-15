// Tracks and terminates the exact subprocess tree owned by a Chrome MCP session.
import { setTimeout as sleepTimeout } from "node:timers/promises";
import type { StdioClientTransport } from "@modelcontextprotocol/sdk/client/stdio.js";
import { toErrorObject } from "#host/error-runtime";
import { runExec } from "#host/process-runtime";
import { normalizeOptionalString } from "#host/string-coerce-runtime";
import {
  CHROME_MCP_PROCESS_EXIT_GRACE_MS,
  ChromeMcpProcessSnapshotError,
  type ChromeMcpOwnedProcess,
  type ChromeMcpProcessCleanupDeps,
  type ChromeMcpProcessCleanupState,
  type ChromeMcpProcessCleanupTarget,
  type ChromeMcpProcessSnapshot,
  type ChromeMcpSession,
} from "./chrome-mcp-contracts.js";

let processCleanupDeps: ChromeMcpProcessCleanupDeps | null = null;

export function setChromeMcpProcessCleanupDepsForTest(
  deps: ChromeMcpProcessCleanupDeps | null,
): void {
  processCleanupDeps = deps;
}

function readChromeMcpTransportPid(transport: StdioClientTransport): number | undefined {
  const pid = transport.pid;
  return typeof pid === "number" && Number.isInteger(pid) && pid > 0 && pid !== process.pid
    ? pid
    : undefined;
}

function parseChromeMcpDelimitedProcessList(
  stdout: string,
  platform: NodeJS.Platform,
): ChromeMcpProcessSnapshot[] {
  return stdout.split(/\r?\n/).flatMap((line) => {
    const [rawPid, rawPpid, rawStarted, ...rawCommand] = line.split("\t");
    const pid = Number.parseInt(rawPid ?? "", 10);
    const ppid = Number.parseInt(rawPpid ?? "", 10);
    const started = normalizeOptionalString(rawStarted);
    const command = normalizeOptionalString(rawCommand.join("\t"));
    return Number.isInteger(pid) && Number.isInteger(ppid) && started && command
      ? [{ pid, ppid, identity: `${platform}:${started}|${command}` }]
      : [];
  });
}

/** Parse one C-locale Unix process table for focused process-identity tests. */
export function parseChromeMcpUnixProcessListForTest(
  stdout: string,
  platform: NodeJS.Platform,
): ChromeMcpProcessSnapshot[] {
  const delimited = stdout.replace(/^\s*(\d+)\s+(\d+)\s+(.{24})\s+(.+)$/gm, "$1\t$2\t$3\t$4");
  return parseChromeMcpDelimitedProcessList(delimited, platform);
}

async function listChromeMcpPlatformProcesses(
  deps: ChromeMcpProcessCleanupDeps | null,
): Promise<ChromeMcpProcessSnapshot[]> {
  try {
    if (deps?.listProcesses) {
      return await deps.listProcesses();
    }
    const { stdout } = await runExec("ps", ["-axww", "-o", "pid=,ppid=,lstart=,command="], {
      env: { ...process.env, LC_ALL: "C", TZ: "UTC" },
      logOutput: false,
      maxBuffer: 4 * 1024 * 1024,
      timeoutMs: 2_000,
    });
    // lstart is a fixed 24-byte C-locale field. Command shares the same row so
    // PID reuse within its one-second resolution cannot match another executable.
    return parseChromeMcpUnixProcessListForTest(stdout, process.platform);
  } catch (err) {
    throw new ChromeMcpProcessSnapshotError(
      err instanceof Error ? err.message : "Unable to inspect the Chrome MCP process tree.",
      { cause: err },
    );
  }
}

function captureChromeMcpProcessTarget(
  rootPid: number,
  snapshots: ChromeMcpProcessSnapshot[],
): ChromeMcpProcessCleanupTarget {
  const byPid = new Map(snapshots.map((snapshot) => [snapshot.pid, snapshot]));
  const root = byPid.get(rootPid);
  if (!root) {
    throw new ChromeMcpProcessSnapshotError(
      `Chrome MCP process identity unavailable for pid ${rootPid}.`,
    );
  }
  const childrenByParent = new Map<number, ChromeMcpProcessSnapshot[]>();
  for (const snapshot of snapshots) {
    const children = childrenByParent.get(snapshot.ppid) ?? [];
    children.push(snapshot);
    childrenByParent.set(snapshot.ppid, children);
  }
  const descendants: ChromeMcpOwnedProcess[] = [];
  const queue = [...(childrenByParent.get(rootPid) ?? [])];
  while (queue.length > 0) {
    const next = queue.shift();
    if (!next || next.pid === process.pid || next.pid === rootPid) {
      continue;
    }
    descendants.push({ pid: next.pid, identity: next.identity });
    queue.push(...(childrenByParent.get(next.pid) ?? []));
  }
  return { root: { pid: root.pid, identity: root.identity }, descendants };
}

function sameChromeMcpProcesses(
  targets: ChromeMcpOwnedProcess[],
  snapshots: ChromeMcpProcessSnapshot[],
): ChromeMcpOwnedProcess[] {
  const currentByPid = new Map(snapshots.map((snapshot) => [snapshot.pid, snapshot.identity]));
  return targets.filter((target) => currentByPid.get(target.pid) === target.identity);
}

export function cleanupTarget(
  state: ChromeMcpProcessCleanupState,
): ChromeMcpProcessCleanupTarget | undefined {
  return state.status === "tracked" || state.status === "uncertain" ? state.target : undefined;
}

export async function refreshChromeMcpCleanupProcess(session: ChromeMcpSession): Promise<void> {
  const state = session.processCleanup;
  if (!state || state.status === "closed") {
    return;
  }
  if (session.processCleanupRefresh) {
    return await session.processCleanupRefresh;
  }
  const refresh = (async () => {
    const existing = cleanupTarget(state);
    const rootPid = existing?.root.pid ?? readChromeMcpTransportPid(session.transport);
    if (!rootPid) {
      if (state.status === "uncertain") {
        throw new Error("Chrome MCP subprocess tree cleanup could not be verified.");
      }
      return;
    }
    const snapshots = await listChromeMcpPlatformProcesses(processCleanupDeps);
    // A catalog reply can start a final census while transport cleanup is already waiting for exit.
    if (session.processCleanup?.status === "closed") {
      return;
    }
    const currentRoot = snapshots.find((snapshot) => snapshot.pid === rootPid);
    if (existing && currentRoot?.identity !== existing.root.identity) {
      if (state.status === "uncertain") {
        throw new Error("Chrome MCP subprocess tree cleanup could not be verified.");
      }
      return;
    }
    const captured = captureChromeMcpProcessTarget(rootPid, snapshots);
    session.processCleanup = {
      status: "tracked",
      target: {
        root: existing?.root ?? captured.root,
        descendants: [
          ...new Map(
            [...(existing?.descendants ?? []), ...captured.descendants].map((owned) => [
              owned.pid,
              owned,
            ]),
          ).values(),
        ],
      },
    };
  })();
  session.processCleanupRefresh = refresh;
  try {
    await refresh;
  } catch (err) {
    // Capture can fail during start, before cleanup runs or the SDK loses its PID.
    if (session.processCleanup?.status !== "closed") {
      const target = cleanupTarget(state);
      session.processCleanup = { status: "uncertain", ...(target ? { target } : {}) };
    }
    throw err;
  } finally {
    if (session.processCleanupRefresh === refresh) {
      session.processCleanupRefresh = undefined;
    }
  }
}

async function currentChromeMcpProcesses(
  targets: ChromeMcpOwnedProcess[],
  deps: ChromeMcpProcessCleanupDeps | null,
): Promise<ChromeMcpOwnedProcess[]> {
  return sameChromeMcpProcesses(targets, await listChromeMcpPlatformProcesses(deps));
}

async function terminateChromeMcpProcessTree(
  target: ChromeMcpProcessCleanupTarget | undefined,
): Promise<void> {
  if (!target) {
    return;
  }

  const deps = processCleanupDeps;
  const targets = [...target.descendants.toReversed(), target.root];
  let surviving = await currentChromeMcpProcesses(targets, deps);
  // A fresh absence proof ends cleanup; snapshots from before awaited shutdown
  // must never authorize signals against a recycled PID.
  if (surviving.length === 0) {
    return;
  }
  const killProcess = deps?.killProcess ?? ((pid, signal) => process.kill(pid, signal));
  const sleep = deps?.sleep ?? sleepTimeout;
  for (const signal of ["SIGTERM", "SIGKILL"] as const) {
    for (const owned of surviving) {
      try {
        killProcess(owned.pid, signal);
      } catch {
        // An owned process can exit after its identity was revalidated.
      }
    }
    await sleep(CHROME_MCP_PROCESS_EXIT_GRACE_MS);
    surviving = await currentChromeMcpProcesses(targets, deps);
    if (surviving.length === 0) {
      return;
    }
  }
  throw new Error(
    `Chrome MCP process cleanup failed for pid ${surviving.map(({ pid }) => pid).join(", ")}.`,
  );
}

export async function closeChromeMcpSessionHandle(session: ChromeMcpSession): Promise<void> {
  let firstError: Error | undefined;
  let cleanupUncertain = session.processCleanup?.status === "uncertain";
  const attempt = async (operation: () => Promise<void>) => {
    try {
      await operation();
    } catch (err) {
      cleanupUncertain ||= err instanceof ChromeMcpProcessSnapshotError;
      firstError ??= toErrorObject(err, "Chrome MCP session cleanup failed.");
    }
  };
  await attempt(async () => await refreshChromeMcpCleanupProcess(session));
  const target = session.processCleanup ? cleanupTarget(session.processCleanup) : undefined;
  const terminateFirst = Boolean(target) && false;
  if (terminateFirst) {
    await attempt(async () => await terminateChromeMcpProcessTree(target));
  }
  // MCP SDK owns the exact spawned ChildProcess; always close it even when
  // descendant discovery or platform tree cleanup fails.
  await attempt(async () => await session.closeTransport());
  if (!terminateFirst) {
    await attempt(async () => await terminateChromeMcpProcessTree(target));
  }
  if (firstError) {
    if (cleanupUncertain) {
      session.processCleanup = { status: "uncertain", ...(target ? { target } : {}) };
    }
    throw firstError;
  }
  session.processCleanup = { status: "closed" };
}
