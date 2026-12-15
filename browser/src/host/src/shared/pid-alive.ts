// Native Node callers load this source closure without a TypeScript import resolver.
import childProcess from "node:child_process";
import { createRequire } from "node:module";
import { resolveDiagnosticProcessEnv } from "../infra/process-env.ts";
const PROCESS_START_TIMEOUT_MS = 1000;
declare const SEALED_RUNTIME_BUILD: boolean;
let darwinNative:
  | {
      library: import("koffi").LibraryHandle;
      query: ReturnType<import("koffi").LibraryHandle["func"]>;
    }
  | undefined;

function readDarwinNativeIdentity(
  pid: number,
): { parentPid: number; startedAt: number; microseconds: number } | null {
  if (
    process.arch !== "arm64" ||
    pid > 0x7fffffff ||
    (typeof SEALED_RUNTIME_BUILD === "boolean" && SEALED_RUNTIME_BUILD)
  ) {
    return null;
  }
  try {
    if (!darwinNative) {
      const koffi: typeof import("koffi").default = createRequire(import.meta.url)("koffi");
      const library = koffi.load("/usr/lib/libproc.dylib");
      const query = library.func(
        "int proc_pidinfo(int pid, int flavor, uint64_t arg, _Out_ void *buffer, int buffersize)",
      );
      darwinNative = { library, query };
    }
    // Darwin's public PROC_PIDTBSDINFO ABI is 136 bytes on arm64.
    // Query every foreign PID afresh; only the callable and its library are retained.
    const bytes = Buffer.alloc(136);
    if (darwinNative.query(pid, 3, 0, bytes, bytes.length) !== bytes.length) {
      return null;
    }
    const parentPid = bytes.readUInt32LE(16);
    const seconds = bytes.readBigUInt64LE(120);
    const microseconds = bytes.readBigUInt64LE(128);
    if (
      bytes.readUInt32LE(12) !== pid ||
      parentPid > 0x7fffffff ||
      seconds === 0n ||
      seconds > BigInt(Number.MAX_SAFE_INTEGER) ||
      microseconds >= 1_000_000n
    ) {
      return null;
    }
    // Published Darwin leases use ps lstart's epoch seconds, not microseconds.
    return { parentPid, startedAt: Number(seconds), microseconds: Number(microseconds) };
  } catch {
    // Missing native packages and denied queries retain the existing bounded ps path.
    return null;
  }
}
// Bound corrupted/cyclic ancestry while allowing nested service supervisors.
// Cache only a successful self read: this identity lasts for the process.
// Failed reads must retry, and foreign PIDs must stay fresh to detect PID reuse.
let selfStartTime: number | null = null;

function isValidPid(pid: number): boolean {
  return Number.isInteger(pid) && pid > 0;
}

/** Returns true only when a positive PID exists. */
export function isPidAlive(pid: number): boolean {
  if (!isValidPid(pid)) {
    return false;
  }
  try {
    process.kill(pid, 0);
  } catch (err) {
    // EPERM means the PID exists but we cannot signal it: a successful existence probe.
    if ((err as NodeJS.ErrnoException).code !== "EPERM") {
      return false;
    }
  }
  return true;
}

function getDarwinProcessStartTime(
  pid: number,
  env: NodeJS.ProcessEnv,
  timeoutMs?: number,
): number | null {
  const started = performance.now();
  const native = readDarwinNativeIdentity(pid);
  if (native) {
    return native.startedAt;
  }
  // The default bounds ps itself; explicit deadlines also pay for native loading.
  const remainingMs =
    timeoutMs === undefined
      ? PROCESS_START_TIMEOUT_MS
      : Math.ceil(timeoutMs - (performance.now() - started));
  if (remainingMs <= 0) {
    return null;
  }
  try {
    const startedAt = childProcess
      .execFileSync("/bin/ps", ["-o", "lstart=", "-p", String(pid)], {
        encoding: "utf8",
        env: { ...resolveDiagnosticProcessEnv(env), LC_ALL: "C", TZ: "UTC" },
        stdio: ["ignore", "pipe", "ignore"],
        timeout: remainingMs,
        killSignal: "SIGKILL",
      })
      .trim();
    // Darwin's lstart output has no timezone. Force UTC for both ps and parsing so
    // a system timezone change cannot make a live lock owner look like PID reuse.
    const startedAtMs = Date.parse(`${startedAt} UTC`);
    return Number.isFinite(startedAtMs) ? Math.floor(startedAtMs / 1000) : null;
  } catch {
    return null;
  }
}

/** Custody recovery needs native birth precision rather than the shipped lease timestamp format. */
export function getProcessInstanceStartTime(pid: number): number | null {
  if (!isValidPid(pid)) {
    return null;
  }
  const native = readDarwinNativeIdentity(pid);
  if (!native) {
    return null;
  }
  const startedAt = native.startedAt * 1_000_000 + native.microseconds;
  return Number.isSafeInteger(startedAt) ? startedAt : null;
}

/** Read a cross-platform process identity for filesystem lock ownership. */
export function getFileLockProcessStartTime(
  pid: number,
  env: NodeJS.ProcessEnv = process.env,
  timeoutMs?: number,
): number | null {
  if (!isValidPid(pid)) {
    return null;
  }
  const isSelf = pid === process.pid;
  if (isSelf && selfStartTime !== null) {
    return selfStartTime;
  }
  const startTime = getDarwinProcessStartTime(pid, env, timeoutMs);
  if (isSelf && startTime !== null) {
    selfStartTime = startTime;
  }
  return startTime;
}
