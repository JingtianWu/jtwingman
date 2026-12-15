import { AsyncLocalStorage } from "node:async_hooks";
import type { ChildProcess } from "node:child_process";
import path from "node:path";
import process from "node:process";
import { toErrorObject } from "../../packages/normalization-core/src/error-coercion.js";
import { execa } from "execa";
import { mergeProcessEnv } from "../infra/process-env.js";
import { getFileLockProcessStartTime, getProcessInstanceStartTime } from "../shared/pid-alive.js";
import { isChildProcessTreeAlive } from "./child-process-tree.js";
import type { CommandProcessCustody } from "./command-process-custody.types.js";
import { CommandProcessCleanupError, type SpawnResult } from "./exec-result.js";
import { killProcessTree } from "./kill-tree.js";
import type { CommandSubprocess } from "./spawn-broker/execa-types.js";
import type { CommandSpawnOptions } from "./spawn-broker/execa-types.js";

export const COMMAND_PROCESS_TREE_KILL_GRACE_MS = 300;
const commandAdmissions = new WeakMap<ChildProcess, Promise<void>>();

/** Waits for the command's process custody admission. */
export async function waitForCommandSpawn(
  child: { nodeChildProcess: ChildProcess } & PromiseLike<unknown>,
): Promise<void> {
  await commandAdmissions.get(child.nodeChildProcess);
}

type ScopedCommand = {
  stop: () => void;
  settle: () => Promise<void>;
};

type CommandProcessScope = {
  signal: AbortSignal;
  children: Set<ScopedCommand>;
  cleanups: Set<Promise<void>>;
  failure?: { error: unknown };
  custody?: CommandProcessCustody;
};

const commandProcessScope = new AsyncLocalStorage<CommandProcessScope>();

export function resolveCommandProcessSignal(signal?: AbortSignal): AbortSignal | undefined {
  const inherited = commandProcessScope.getStore()?.signal;
  return inherited ? AbortSignal.any(signal ? [inherited, signal] : [inherited]) : signal;
}

/** Join the command owner's cleanup separately from its bounded caller result. */
export function retainCommandProcessCleanup(cleanup: Promise<SpawnResult["cleanup"] | void>): void {
  const scope = commandProcessScope.getStore();
  if (!scope) {
    return;
  }
  const settled = cleanup.then(
    (result) => {
      if (result === "uncertain") {
        scope.failure ??= { error: new CommandProcessCleanupError() };
      }
    },
    (error: unknown) => {
      scope.failure ??= { error };
    },
  );
  scope.cleanups.add(settled);
  void settled.then(() => scope.cleanups.delete(settled));
}

function retainCommandProcess(
  scope: CommandProcessScope,
  child: { pid?: number; nodeChildProcess: ChildProcess } & PromiseLike<unknown>,
  reservation?: ReturnType<CommandProcessCustody["reserve"]>,
): void {
  let pid: number | undefined;
  let startedAt: number | null = null;
  let stopped = false;
  let groupExtinct = false;
  let bindingFailed = false;
  let custodySettled = false;
  const settleCustody = () => {
    if (!reservation || bindingFailed || custodySettled) {
      return;
    }
    try {
      reservation.settled();
      custodySettled = true;
    } catch (error) {
      bindingFailed = true;
      throw error;
    }
  };
  const nativeChild = child.nodeChildProcess;
  const stop = () => {
    if (stopped || pid === undefined) {
      return;
    }
    stopped = true;
    // A live direct child holds PID custody even when its optional timestamp probe failed.
    if (nativeChild.exitCode !== null || nativeChild.signalCode !== null) {
      // Descendants can exit after pipe closure retained this command. An absent
      // group has settled even if another process now owns the retired root PID.
      if (!isChildProcessTreeAlive({ pid })) {
        groupExtinct = true;
        return;
      }
      const currentStart = getFileLockProcessStartTime(pid);
      if (currentStart !== null && currentStart !== startedAt) {
        throw new CommandProcessCleanupError();
      }
    }
    killProcessTree(pid, { detached: true, force: true });
  };
  const initialize = () => {
    pid = child.pid;
    if (pid !== undefined) {
      try {
        startedAt = getFileLockProcessStartTime(pid);
        reservation?.spawned({ pid, startedAt: getProcessInstanceStartTime(pid) });
        if (scope.signal.aborted) {
          stop();
        }
      } catch (error) {
        bindingFailed = true;
        scope.failure ??= { error };
        stop();
        throw error;
      }
    }
  };
  let bindingError: { error: unknown } | undefined;
  let readiness: Promise<void>;
  try {
    initialize();
    readiness = Promise.resolve();
  } catch (error) {
    bindingError = { error };
    readiness = Promise.reject(toErrorObject(error, "Command process custody admission failed"));
  }
  commandAdmissions.set(nativeChild, readiness);
  // Admission is retained before remote readiness, and rejection is observed immediately.
  const completed = Promise.resolve(child).then(
    () => undefined,
    () => undefined,
  );

  const initialized = readiness.catch((error: unknown) => {
    scope.failure ??= { error };
  });
  const owned: ScopedCommand = {
    stop,
    async settle() {
      await initialized;
      await completed;
      if (groupExtinct) {
        settleCustody();
        return;
      }
      if (pid === undefined) {
        settleCustody();
        return;
      }
      // Pipe closure is not extinction: observe this exact group after its stop.
      const deadline = Date.now() + COMMAND_PROCESS_TREE_KILL_GRACE_MS;
      while (isChildProcessTreeAlive({ pid })) {
        const currentStart = getFileLockProcessStartTime(pid);
        const remaining = deadline - Date.now();
        if ((currentStart !== null && currentStart !== startedAt) || remaining <= 0) {
          throw new CommandProcessCleanupError();
        }
        await new Promise<void>((resolve) => {
          setTimeout(resolve, Math.min(25, remaining));
        });
      }
      settleCustody();
    },
  };
  scope.children.add(owned);
  void completed.then(() => {
    // Failed launches must retire before a later command can strand the enclosing scope.
    const neverStarted = pid === undefined;
    if (neverStarted || (pid !== undefined && !isChildProcessTreeAlive({ pid }))) {
      try {
        settleCustody();
        scope.children.delete(owned);
      } catch (error) {
        scope.failure ??= { error };
      }
    }
  });
  if (bindingError) {
    throw bindingError.error;
  }
}

type SpawnCommandOptions = CommandSpawnOptions & {
  baseEnv?: NodeJS.ProcessEnv;
  /** The command runner routes scope cancellation through its termination owner. */
  inheritScopeCancellation?: boolean;
};

/** Spawn through the canonical argv and environment boundary. */
export function spawnCommand<OptionsType extends SpawnCommandOptions = SpawnCommandOptions>(
  argv: string[],
  options: OptionsType = {} as OptionsType,
): CommandSubprocess<OptionsType> {
  const scope = commandProcessScope.getStore();
  if (scope?.signal.aborted) {
    throw new Error("Command process scope is closed");
  }
  const sourceOptions: SpawnCommandOptions = options;
  const {
    baseEnv,
    env,
    cancelSignal,
    inheritScopeCancellation = true,
    ...execaOptions
  } = sourceOptions;
  const commandEnv = resolveCommandEnv({ argv, baseEnv, env });
  const [command = "", ...args] = argv;
  const commandOptions: CommandSpawnOptions = {
    ...execaOptions,
    cancelSignal: inheritScopeCancellation
      ? resolveCommandProcessSignal(cancelSignal)
      : cancelSignal,
    ...(scope ? { killDescendants: true } : {}),
    env: commandEnv,
    extendEnv: false,
    shell: false,
  };
  const reservation = scope?.custody?.reserve([command, ...args]);
  const child: CommandSubprocess<CommandSpawnOptions> = execa(command, args, commandOptions);
  if (scope) {
    retainCommandProcess(scope, child, reservation);
  }
  return child as CommandSubprocess<OptionsType>;
}

export function resolveCommandEnv(params: {
  argv: string[];
  env?: NodeJS.ProcessEnv;
  baseEnv?: NodeJS.ProcessEnv;
  platform?: NodeJS.Platform;
}): NodeJS.ProcessEnv {
  const baseEnv = params.baseEnv ?? process.env;
  const cmd = path.basename(params.argv[0] ?? "");
  const shouldSuppressNpmFund =
    cmd === "npm" || (cmd === "node" && (params.argv[1] ?? "").includes("npm-cli.js"));

  const resolvedEnv = mergeProcessEnv([baseEnv, params.env]);
  if (shouldSuppressNpmFund) {
    resolvedEnv.NPM_CONFIG_FUND ??= "false";
    resolvedEnv.npm_config_fund ??= "false";
  }
  return resolvedEnv;
}
