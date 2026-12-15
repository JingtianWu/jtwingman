import { isDeepStrictEqual } from "node:util";
import { loadBrowserConfigForRuntimeRefresh } from "./config-refresh-source.js";
import { resolveBrowserConfig, resolveProfile, type ResolvedBrowserProfile } from "./config.js";
import { beginProfileTransition, getProfileLifecycle } from "./server-context.lifecycle.js";
import type { BrowserServerState, ProfileRuntimeState } from "./server-context.types.js";

function changedProfileInvariants(
  current: ResolvedBrowserProfile,
  next: ResolvedBrowserProfile,
  previousConfig: BrowserServerState["resolved"],
  nextConfig: BrowserServerState["resolved"],
): string[] {
  const changed: string[] = (["cdpUrl", "cdpPort", "driver"] as const).filter(
    (key) => current[key] !== next[key],
  );
  const currentUsesLocalManagedLaunch =
    current.driver === "jt" && !current.attachOnly && current.cdpIsLoopback;
  const nextUsesLocalManagedLaunch = next.driver === "jt" && !next.attachOnly && next.cdpIsLoopback;
  if ((current.engine ?? "chromium") !== (next.engine ?? "chromium")) {
    changed.push("engine");
  }
  if (currentUsesLocalManagedLaunch && nextUsesLocalManagedLaunch) {
    changed.push(
      ...(["headless", "executablePath"] as const).filter((key) => current[key] !== next[key]),
    );
    if (previousConfig.noSandbox !== nextConfig.noSandbox) {
      changed.push("noSandbox");
    }
    if (!isDeepStrictEqual(previousConfig.extraArgs, nextConfig.extraArgs)) {
      changed.push("extraArgs");
    }
  }
  changed.push(
    ...(["attachOnly", "cdpIsLoopback"] as const).filter((key) => current[key] !== next[key]),
    ...(["userDataDir", "mcpCommand"] as const).filter(
      (key) => (current[key] ?? "") !== (next[key] ?? ""),
    ),
  );
  if (!isDeepStrictEqual(current.mcpArgs, next.mcpArgs)) {
    changed.push("mcpArgs");
  }
  return changed;
}

function queueRemovedProfileCleanup(params: {
  current: BrowserServerState;
  name: string;
  runtime: ProfileRuntimeState;
  initial: boolean;
}) {
  const actor = getProfileLifecycle(params.runtime);
  if (!params.initial && (!actor.blockedReason || actor.transitionReason)) {
    return;
  }
  params.runtime.lastTargetId = null;
  void beginProfileTransition({
    state: params.current,
    runtime: params.runtime,
    reason: params.initial ? "profile removed from config" : "profile removal cleanup retry",
    terminal: "config-removed",
    advanceConfigRevision: params.initial,
    exposeReason: true,
  })
    .then(() => {
      if (params.current.profiles.get(params.name) === params.runtime) {
        params.current.profiles.delete(params.name);
      }
    })
    .catch(() => {});
}

function applyResolvedConfig(
  current: BrowserServerState,
  freshResolved: BrowserServerState["resolved"],
) {
  const previousResolved = current.resolved;
  current.resolved = {
    ...freshResolved,
    // Admission and security belong to the running service; a request must
    // not adopt changes that are waiting for its restart.
    enabled: previousResolved.enabled,
    evaluateEnabled: previousResolved.evaluateEnabled,
    ssrfPolicy: previousResolved.ssrfPolicy,
  };
  for (const [name, runtime] of current.profiles) {
    const actor = getProfileLifecycle(runtime);
    if (actor.terminal === "config-removed") {
      queueRemovedProfileCleanup({ current, name, runtime, initial: false });
      continue;
    }
    if (actor.terminal) {
      continue;
    }
    const nextProfile = resolveProfile(current.resolved, name);
    if (nextProfile) {
      if (actor.blockedReason && !actor.transitionReason) {
        void beginProfileTransition({
          state: current,
          runtime,
          reason: "profile invariant cleanup retry",
          captureProfileResources: false,
          exposeReason: true,
        }).catch(() => {});
        continue;
      }
      const changed = changedProfileInvariants(
        runtime.profile,
        nextProfile,
        previousResolved,
        freshResolved,
      );
      if (changed.length > 0) {
        const reason = `profile invariants changed: ${changed.join(", ")}`;
        void beginProfileTransition({
          state: current,
          runtime,
          reason,
          advanceConfigRevision: true,
          exposeReason: true,
        }).catch(() => {});
        runtime.lastTargetId = null;
      }
      runtime.profile = nextProfile;
      continue;
    }
    queueRemovedProfileCleanup({ current, name, runtime, initial: true });
  }
}

/** Refreshes the Browser runtime's resolved config from disk when hot reload is enabled. */
export function refreshResolvedBrowserConfigFromDisk(params: {
  current: BrowserServerState;
  refreshConfigFromDisk: boolean;
}) {
  if (!params.refreshConfigFromDisk) {
    return;
  }

  // Route-level refresh should use the shared runtime config. Config mutations
  // refresh that snapshot and decide whether the wider runtime should restart.
  const cfg = loadBrowserConfigForRuntimeRefresh();
  const freshResolved = resolveBrowserConfig(cfg.browser);
  applyResolvedConfig(params.current, freshResolved);
}
