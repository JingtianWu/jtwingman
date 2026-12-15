// Test helpers for the browser service: temp folders cleaned after each test, a temporary
// service home, and the live-test gate.
import fs from "node:fs";
import fsp from "node:fs/promises";
import os from "node:os";
import path from "node:path";

export type { ServiceConfig } from "./src/host/config-contracts.js";

type RegisterTempDirCleanup = (cleanup: () => void) => unknown;

type AutoCleanupTempDirTracker = {
  readonly dirs: ReadonlySet<string>;
  make(prefix: string, root?: string): string;
};

/** A temp dir tracker whose folders are removed by the registered cleanup (e.g. `afterEach`). */
export function useAutoCleanupTempDirTracker(
  registerCleanup: RegisterTempDirCleanup,
): AutoCleanupTempDirTracker {
  const dirs = new Set<string>();
  registerCleanup(() => {
    const errors: unknown[] = [];
    for (const dir of [...dirs]) {
      try {
        fs.rmSync(dir, { recursive: true, force: true, maxRetries: 5, retryDelay: 20 });
        dirs.delete(dir);
      } catch (error) {
        errors.push(error);
      }
    }
    if (errors.length === 1) {
      throw errors[0];
    }
    if (errors.length > 1) {
      throw new AggregateError(errors, "Test temporary directory cleanup failed");
    }
  });
  return {
    dirs,
    make(prefix: string, root?: string): string {
      const dir = fs.mkdtempSync(path.join(root ?? fs.realpathSync.native(os.tmpdir()), prefix));
      dirs.add(dir);
      return dir;
    },
  };
}

export type TempHomeEnv = {
  home: string;
  restore: () => Promise<void>;
};

/** A temporary HOME with the service home (`JT_BROWSER_HOME`) inside it. */
export async function createTempHomeEnv(prefix: string): Promise<TempHomeEnv> {
  const home = await fsp.mkdtemp(path.join(os.tmpdir(), prefix));
  const serviceHome = path.join(home, "browser");
  await fsp.mkdir(serviceHome, { mode: 0o700 });
  const saved = { HOME: process.env.HOME, JT_BROWSER_HOME: process.env.JT_BROWSER_HOME };
  process.env.HOME = home;
  process.env.JT_BROWSER_HOME = serviceHome;
  return {
    home,
    restore: async () => {
      for (const [key, value] of Object.entries(saved)) {
        if (value === undefined) {
          delete process.env[key];
        } else {
          process.env[key] = value;
        }
      }
      await fsp.rm(home, { recursive: true, force: true });
    },
  };
}

/** Live tests run only when `LIVE` (or one of `extraEnvVars`) is set to a true value. */
export function isLiveTestEnabled(
  extraEnvVars: readonly string[] = [],
  env: NodeJS.ProcessEnv = process.env,
): boolean {
  return [...extraEnvVars, "LIVE"].some((name) =>
    ["1", "true", "yes", "on"].includes((env[name] ?? "").trim().toLowerCase()),
  );
}

/** Import a module by URL relative to another module; the query string keeps instances apart. */
export async function importFreshModule<TModule>(
  from: string,
  specifier: string,
): Promise<TModule> {
  return (await import(/* @vite-ignore */ new URL(specifier, from).href)) as TModule;
}

/** Run `fn` with the given environment values, restoring the previous ones afterwards. */
export function withEnv<T>(env: Record<string, string | undefined>, fn: () => T): T {
  const saved = Object.fromEntries(Object.keys(env).map((key) => [key, process.env[key]]));
  const apply = (values: Record<string, string | undefined>) => {
    for (const [key, value] of Object.entries(values)) {
      if (value === undefined) {
        delete process.env[key];
      } else {
        process.env[key] = value;
      }
    }
  };
  apply(env);
  try {
    return fn();
  } finally {
    apply(saved);
  }
}

/** Run `run` with a fresh temp folder that is removed afterwards. */
export async function withTempDir<T>(prefix: string, run: (dir: string) => Promise<T>): Promise<T> {
  const dir = await fsp.mkdtemp(path.join(os.tmpdir(), prefix));
  try {
    return await run(dir);
  } finally {
    await fsp.rm(dir, { recursive: true, force: true });
  }
}

export type TestState = {
  /** The temporary service home (`JT_BROWSER_HOME`). */
  root: string;
  /** A path inside the service home. */
  statePath(...parts: string[]): string;
  /** Writes a file inside the service home and returns its path. */
  writeText(relativePath: string, value: string): Promise<string>;
  /** Writes the service's `config.json`. */
  writeConfig(config: import("./src/host/config-contracts.js").ServiceConfig): Promise<void>;
  cleanup(): Promise<void>;
};

/** A temporary service home for one test, with its settings file. */
export async function createTestState(options: { prefix?: string } = {}): Promise<TestState> {
  const root = await fsp.mkdtemp(path.join(os.tmpdir(), options.prefix ?? "jt-browser-state-"));
  const saved = process.env.JT_BROWSER_HOME;
  process.env.JT_BROWSER_HOME = root;
  return {
    root,
    statePath: (...parts) => path.join(root, ...parts),
    async writeText(relativePath, value) {
      const file = path.join(root, relativePath);
      await fsp.mkdir(path.dirname(file), { recursive: true });
      await fsp.writeFile(file, value, "utf8");
      return file;
    },
    async writeConfig(config) {
      await fsp.writeFile(path.join(root, "config.json"), `${JSON.stringify(config, null, 2)}\n`, {
        mode: 0o600,
      });
    },
    async cleanup() {
      if (saved === undefined) {
        delete process.env.JT_BROWSER_HOME;
      } else {
        process.env.JT_BROWSER_HOME = saved;
      }
      await fsp.rm(root, { recursive: true, force: true });
    },
  };
}
