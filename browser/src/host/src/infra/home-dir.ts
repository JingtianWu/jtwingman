// Resolves the user's home and platform-specific config directories.
import os from "node:os";
import path from "node:path";
import {
  normalizeHomeDirValue,
  resolveEffectiveHomeDir,
} from "../../packages/normalization-core/src/home-dir.js";
import { tryProcessCwd } from "./safe-cwd.js";

/** Resolves the effective home or falls back to cwd when no home source exists. */
export function resolveRequiredHomeDir(
  env: NodeJS.ProcessEnv = process.env,
  homedir: () => string = os.homedir,
): string {
  const resolved = resolveEffectiveHomeDir(env, homedir) ?? tryProcessCwd();
  if (resolved) {
    return path.resolve(resolved);
  }
  throw new Error(
    "Unable to resolve a home directory: set HOME or USERPROFILE, or run from an existing directory.",
  );
}

/** Expands leading `~`, `~/`, or `~\` with the effective home when one is known. */
export function expandHomePrefix(
  input: string,
  opts?: {
    home?: string;
    env?: NodeJS.ProcessEnv;
    homedir?: () => string;
  },
): string {
  if (!input.startsWith("~")) {
    return input;
  }
  const home =
    normalizeHomeDirValue(opts?.home) ??
    resolveEffectiveHomeDir(opts?.env ?? process.env, opts?.homedir ?? os.homedir);
  if (!home) {
    return input;
  }
  return input.replace(/^~(?=$|[\\/])/, () => home);
}

type HomePathOptions = {
  env?: NodeJS.ProcessEnv;
  homedir?: () => string;
};

function resolvePathWithHome(
  input: string,
  opts: HomePathOptions | undefined,
  resolveHome: typeof resolveRequiredHomeDir,
): string {
  const trimmed = input.trim();
  if (!trimmed) {
    return trimmed;
  }
  if (trimmed.startsWith("~")) {
    const expanded = expandHomePrefix(trimmed, {
      home: resolveHome(opts?.env ?? process.env, opts?.homedir ?? os.homedir),
      env: opts?.env,
      homedir: opts?.homedir,
    });
    return path.resolve(expanded);
  }
  return path.resolve(trimmed);
}

/** Resolves a user-supplied path after trimming and expanding against the effective home. */
export function resolveHomeRelativePath(input: string, opts?: HomePathOptions): string {
  return resolvePathWithHome(input, opts, resolveRequiredHomeDir);
}

/** Resolves a user path against the effective home, preserving an empty input. */
export function resolveUserPath(
  input: string,
  env: NodeJS.ProcessEnv = process.env,
  homedir: () => string = os.homedir,
): string {
  if (!input) {
    return "";
  }
  return resolveHomeRelativePath(input, { env, homedir });
}
