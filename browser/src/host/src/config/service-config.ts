// The browser service's settings: `config.json` in its home.
// The service owns this file; it writes profiles it creates (cookie import) and the default
// profile back to it.
import { randomUUID } from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import type { ServiceConfig } from "../../config-contracts.js";
import { ServiceConfigSchema } from "../../config-schema.js";
import { resolveConfigDir } from "../infra/config-dir.js";

type CachedConfig = { file: string; mtimeMs: number; size: number; config: ServiceConfig };

let snapshot: ServiceConfig | undefined;
let cache: CachedConfig | undefined;
let writes: Promise<unknown> = Promise.resolve();

/** The settings file's path. */
export function resolveServiceConfigPath(env: NodeJS.ProcessEnv = process.env): string {
  return path.join(resolveConfigDir(env), "config.json");
}

function readServiceConfigFile(file: string): ServiceConfig {
  let stat: fs.Stats;
  try {
    stat = fs.statSync(file);
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") {
      return {};
    }
    throw error;
  }
  if (cache && cache.file === file && cache.mtimeMs === stat.mtimeMs && cache.size === stat.size) {
    return cache.config;
  }
  const config = ServiceConfigSchema.parse(JSON.parse(fs.readFileSync(file, "utf8")));
  cache = { file, mtimeMs: stat.mtimeMs, size: stat.size, config };
  return config;
}

/** The current settings; a missing file means every default. Changes apply on the next read. */
export function getRuntimeConfig(): ServiceConfig {
  return snapshot ?? readServiceConfigFile(resolveServiceConfigPath());
}

/** The settings as written, before defaults; the file is already that source. */
export function getRuntimeConfigSourceSnapshot(): ServiceConfig | undefined {
  return getRuntimeConfig();
}

/** Pins the settings in memory instead of the file (tests). */
export function setRuntimeConfigSnapshot(config: ServiceConfig): void {
  snapshot = config;
}

/** Returns to the settings file. */
export function clearRuntimeConfigSnapshot(): void {
  snapshot = undefined;
  cache = undefined;
}

/** Applies one change to the settings file: read, mutate a copy, validate, write atomically. */
export async function mutateConfigFile<T = void>(params: {
  mutate: (draft: ServiceConfig) => T | Promise<T>;
}): Promise<{ result: T }> {
  const run = async (): Promise<{ result: T }> => {
    const file = resolveServiceConfigPath();
    const draft = structuredClone(snapshot ?? readServiceConfigFile(file));
    const result = await params.mutate(draft);
    const config = ServiceConfigSchema.parse(draft);
    if (snapshot) {
      snapshot = config;
      return { result };
    }
    fs.mkdirSync(path.dirname(file), { recursive: true, mode: 0o700 });
    const temporary = `${file}.${randomUUID()}.tmp`;
    fs.writeFileSync(temporary, `${JSON.stringify(config, null, 2)}\n`, { mode: 0o600 });
    fs.renameSync(temporary, file);
    cache = undefined;
    return { result };
  };
  const pending = writes.then(run, run);
  writes = pending.catch(() => {});
  return await pending;
}
