// The browser service's durable keyed state: bounded JSON namespaces in `state.sqlite` in the
// service's home, with observation, compare-and-apply and bound authority.
import { createHash } from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import type { DatabaseSync } from "node:sqlite";
import { resolveConfigDir } from "../infra/config-dir.js";
import { openNodeSqliteDatabase } from "../infra/node-sqlite.js";

export type KeyedStoreEntry<T> = {
  key: string;
  value: T;
  createdAt: number;
};

/** An opaque comparison of one key's live value, not ownership. */
export type KeyedStoreObservation<T> = {
  value: T | undefined;
  comparison: string;
};

export type KeyedStoreCompareIntent<T> =
  | { operation: "update"; action: "set"; value: T }
  | { operation: "update" | "delete"; action: "keep" }
  | { operation: "delete"; action: "delete" };

export type KeyedStoreCompareResult<T> =
  | { status: "applied" | "unchanged" }
  | { status: "conflict"; current: KeyedStoreObservation<T> };

export type KeyedStore<T> = {
  register(key: string, value: T, opts?: { assertCurrent?: () => void }): Promise<void>;
  lookup(key: string): Promise<T | undefined>;
  entries(): Promise<KeyedStoreEntry<T>[]>;
  delete(key: string, opts?: { assertCurrent?: () => void }): Promise<boolean>;
  clear(): Promise<void>;
  /** Prepares a mutation observation of one key. */
  observe(key: string): Promise<KeyedStoreObservation<T>>;
  /** Applies the intent only if the key still matches the observation; conflicts may retry. */
  compareAndApply(
    key: string,
    comparison: string,
    intent: KeyedStoreCompareIntent<T>,
  ): Promise<KeyedStoreCompareResult<T>>;
  /** Binds the caller's authority: checked after each read completes and before each write. */
  withCurrent(authority: { assertCurrent: () => void }): KeyedStore<T>;
};

export type OpenKeyedStoreOptions = {
  namespace: string;
  maxEntries: number;
  overflowPolicy?: "evict-oldest" | "reject-new";
};

let database: { file: string; db: DatabaseSync } | undefined;

function openDatabase(): DatabaseSync {
  const file = path.join(resolveConfigDir(), "state.sqlite");
  if (database?.file === file) {
    return database.db;
  }
  database?.db.close();
  fs.mkdirSync(path.dirname(file), { recursive: true, mode: 0o700 });
  // The guarded opener refuses SQLite builds with the WAL-reset corruption bug.
  const db = openNodeSqliteDatabase(file);
  db.exec(`
    PRAGMA journal_mode = WAL;
    PRAGMA busy_timeout = 5000;
    CREATE TABLE IF NOT EXISTS keyed_state (
      namespace TEXT NOT NULL,
      key TEXT NOT NULL,
      value TEXT NOT NULL,
      created_at INTEGER NOT NULL,
      PRIMARY KEY (namespace, key)
    ) STRICT;
  `);
  database = { file, db };
  return db;
}

/** Closes the state database (service shutdown and tests). */
export function closeKeyedStateDatabase(): void {
  database?.db.close();
  database = undefined;
}

const ABSENT = "absent";

function comparisonOf(raw: string | undefined): string {
  return raw === undefined ? ABSENT : createHash("sha256").update(raw).digest("hex");
}

/** Opens one bounded namespace of the service's keyed state. */
export function openKeyedStore<T>(options: OpenKeyedStoreOptions): KeyedStore<T> {
  const { namespace, maxEntries } = options;
  const overflowPolicy = options.overflowPolicy ?? "evict-oldest";

  const readRaw = (key: string): string | undefined => {
    const row = openDatabase()
      .prepare("SELECT value FROM keyed_state WHERE namespace = ? AND key = ?")
      .get(namespace, key) as { value: string } | undefined;
    return row?.value;
  };

  const write = (key: string, raw: string) => {
    const db = openDatabase();
    db.exec("BEGIN IMMEDIATE");
    try {
      const exists = db
        .prepare("SELECT 1 FROM keyed_state WHERE namespace = ? AND key = ?")
        .get(namespace, key);
      if (!exists) {
        const { count } = db
          .prepare("SELECT COUNT(*) AS count FROM keyed_state WHERE namespace = ?")
          .get(namespace) as { count: number };
        if (count >= maxEntries) {
          if (overflowPolicy === "reject-new") {
            throw new Error(
              `Keyed state namespace ${namespace} reached its ${maxEntries}-row limit.`,
            );
          }
          db.prepare(
            `DELETE FROM keyed_state WHERE namespace = ? AND key IN (
              SELECT key FROM keyed_state WHERE namespace = ? ORDER BY created_at, key LIMIT ?)`,
          ).run(namespace, namespace, count - maxEntries + 1);
        }
      }
      db.prepare(
        `INSERT INTO keyed_state (namespace, key, value, created_at) VALUES (?, ?, ?, ?)
         ON CONFLICT (namespace, key) DO UPDATE SET value = excluded.value`,
      ).run(namespace, key, raw, Date.now());
      db.exec("COMMIT");
    } catch (error) {
      db.exec("ROLLBACK");
      throw error;
    }
  };

  const remove = (key: string): boolean =>
    Number(
      openDatabase()
        .prepare("DELETE FROM keyed_state WHERE namespace = ? AND key = ?")
        .run(namespace, key).changes,
    ) > 0;

  const create = (assertCurrent?: () => void): KeyedStore<T> => {
    const afterRead = <V>(value: V): V => {
      assertCurrent?.();
      return value;
    };
    const store: KeyedStore<T> = {
      register: async (key, value, opts) => {
        assertCurrent?.();
        opts?.assertCurrent?.();
        write(key, JSON.stringify(value));
      },
      lookup: async (key) => {
        const raw = readRaw(key);
        return afterRead(raw === undefined ? undefined : (JSON.parse(raw) as T));
      },
      entries: async () => {
        const rows = openDatabase()
          .prepare(
            "SELECT key, value, created_at FROM keyed_state WHERE namespace = ? ORDER BY key",
          )
          .all(namespace) as Array<{ key: string; value: string; created_at: number }>;
        return afterRead(
          rows.map((row) => ({
            key: row.key,
            value: JSON.parse(row.value) as T,
            createdAt: row.created_at,
          })),
        );
      },
      delete: async (key, opts) => {
        assertCurrent?.();
        opts?.assertCurrent?.();
        return remove(key);
      },
      clear: async () => {
        assertCurrent?.();
        openDatabase().prepare("DELETE FROM keyed_state WHERE namespace = ?").run(namespace);
      },
      observe: async (key) => {
        const raw = readRaw(key);
        return afterRead({
          value: raw === undefined ? undefined : (JSON.parse(raw) as T),
          comparison: comparisonOf(raw),
        });
      },
      compareAndApply: async (key, comparison, intent) => {
        const raw = readRaw(key);
        if (comparisonOf(raw) !== comparison) {
          return {
            status: "conflict",
            current: {
              value: raw === undefined ? undefined : (JSON.parse(raw) as T),
              comparison: comparisonOf(raw),
            },
          };
        }
        if (intent.action === "keep") {
          return { status: "unchanged" };
        }
        assertCurrent?.();
        if (intent.action === "delete") {
          return { status: remove(key) ? "applied" : "unchanged" };
        }
        write(key, JSON.stringify(intent.value));
        return { status: "applied" };
      },
      withCurrent: (authority) =>
        create(() => {
          assertCurrent?.();
          authority.assertCurrent();
        }),
    };
    return store;
  };
  return create();
}
