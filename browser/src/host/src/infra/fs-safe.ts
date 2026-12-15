// Re-exports fs-safe helpers with the service's defaults and wrappers.
import path from "node:path";
import "@openclaw/fs-safe/errors";
import { writeExternalFileWithinRoot as writeExternalFileWithinRootBase } from "@openclaw/fs-safe/output";
import {
  root as fsSafeRoot,
  type Root as FsSafeRoot,
  type RootDefaults,
} from "@openclaw/fs-safe/root";

export { FsSafeError } from "@openclaw/fs-safe/errors";
export { isPathInside } from "@openclaw/fs-safe/path";
// The broad Plugin SDK infra barrel re-exports this facade. Keep fs-safe 0.5's
// new Root.walk capability core-only until a dedicated plugin contract is approved.
export type Root = Omit<FsSafeRoot, "walk">;

export async function root(rootDir: string, defaults?: RootDefaults): Promise<Root> {
  return await fsSafeRoot(rootDir, defaults);
}

export type ExternalFileWriteOptions = {
  rootDir: string;
  path: string;
  write: (tempPath: string) => Promise<void>;
  fallbackFileName?: string;
  tempPrefix?: string;
};

export type ExternalFileWriteResult = {
  path: string;
};

export async function writeExternalFileWithinRoot(
  options: ExternalFileWriteOptions,
): Promise<ExternalFileWriteResult> {
  const requestedPath = path.resolve(options.rootDir, options.path);
  const result = await writeExternalFileWithinRootBase({
    rootDir: options.rootDir,
    path: options.path,
    write: options.write,
    staging: "sibling",
    producerIsolation: "private-directory",
    fallbackFileName: options.fallbackFileName ?? options.tempPrefix,
  });
  // Preserve the caller-facing path spelling while carrying forward any
  // portable basename selected by fs-safe (for example, /var vs /private/var).
  return { path: path.join(path.dirname(requestedPath), path.basename(result.path)) };
}
export { readLocalFileSafely } from "@openclaw/fs-safe/root";
export { withTimeout } from "@openclaw/fs-safe/advanced";
