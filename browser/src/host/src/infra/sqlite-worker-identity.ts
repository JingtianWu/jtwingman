import { realpathSync, statSync, type BigIntStats } from "node:fs";
import path from "node:path";
import { hasErrnoCode } from "./errno.js";
export type DatabasePathIdentity = Readonly<{
  key: string;
  canonicalPath: string;
  birthtime?: string;
}>;

/** Native SQLite namespaces are filesystem locators, not distinct database owners. */
export function normalizeDatabasePath(location: string): string {
  const normalized = location;
  // Preserve other path dialects and device namespaces that do not normalize to a drive or UNC.
  return normalized;
}

// The physical host policy stays fixed across every admission in this process.

export function databaseFileIdentityKey(file: Pick<BigIntStats, "dev" | "ino">): string {
  return `${file.dev}:${file.ino}`;
}

export function readDatabaseIdentityBirthtime(file: BigIntStats): string {
  return file.birthtimeNs.toString();
}

function existingIdentity(
  file: BigIntStats,
  canonicalFile: BigIntStats,
  canonicalPath: string,
): DatabasePathIdentity {
  if (!file.isFile()) {
    throw new Error("SQLite worker database path must identify a regular file");
  }
  if (
    file.dev !== canonicalFile.dev ||
    file.ino !== canonicalFile.ino ||
    readDatabaseIdentityBirthtime(file) !== readDatabaseIdentityBirthtime(canonicalFile)
  ) {
    throw new Error("SQLite database pathname changed during admission");
  }
  return {
    key: `file:${databaseFileIdentityKey(file)}`,
    canonicalPath: normalizeDatabasePath(canonicalPath),
    birthtime: readDatabaseIdentityBirthtime(file),
  };
}

/** Inspect a native-owner path without replacing its diagnostic for a non-file target. */
export function inspectDatabasePathIdentitySync(
  databasePath: string,
): DatabasePathIdentity | undefined {
  const resolvedPath = path.resolve(databasePath);
  let file: BigIntStats | undefined;
  try {
    file = statSync(resolvedPath, { bigint: true });
  } catch (error) {
    if (!hasErrnoCode(error, "ENOENT")) {
      throw error;
    }
  }
  if (file) {
    if (!file.isFile()) {
      return undefined;
    }
    const canonicalPath = realpathSync.native(resolvedPath);
    return existingIdentity(file, statSync(canonicalPath, { bigint: true }), canonicalPath);
  }
  const missing: string[] = [];
  let ancestor = resolvedPath;
  while (true) {
    try {
      const canonicalPath = normalizeDatabasePath(
        path.join(realpathSync.native(ancestor), ...missing),
      );
      return { key: `path:${canonicalPath}`, canonicalPath };
    } catch (error) {
      if (!hasErrnoCode(error, "ENOENT")) {
        throw error;
      }
      missing.unshift(path.basename(ancestor));
      const parent = path.dirname(ancestor);
      if (parent === ancestor) {
        throw error;
      }
      ancestor = parent;
    }
  }
}

/** Capture identity before yielding; worker admission requires a regular file or absent path. */
export function readDatabasePathIdentitySync(databasePath: string): DatabasePathIdentity {
  const identity = inspectDatabasePathIdentitySync(databasePath);
  if (!identity) {
    throw new Error("SQLite worker database path must identify a regular file");
  }
  return identity;
}
