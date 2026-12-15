// Shared per-database SQLite execution and Kysely cache state so lifecycle
// owners (sqlite-transaction) can clear caches without value-loading kysely.
// Doctor/setup closures cold-load transaction consumers; keep this file
// independent of the Kysely value graph.
import type { DatabaseSync, StatementSync } from "node:sqlite";
import { resolveGlobalSingleton } from "../shared/global-singleton.js";
export const { kyselyByDatabase, queryErrorHandlerByDatabase } = resolveGlobalSingleton(
  Symbol.for("jt.sqliteKyselyCacheState"),
  () => ({
    kyselyByDatabase: new WeakMap<DatabaseSync, unknown>(),
    queryErrorHandlerByDatabase: new WeakMap<DatabaseSync, (error: unknown) => void>(),
  }),
);
// Cached statements retain their database. Per-instance lifecycle wrappers clear
// both caches before close, including callers from transformed SDK module graphs.
const statementCacheSymbol = Symbol.for("jt.kyselySyncStatementCache");
const statementInvalidationSymbol = Symbol.for("jt.kyselySyncStatementInvalidation");
const statementCacheEnabledSymbol = Symbol.for("jt.kyselySyncStatementCacheEnabled");
const authorizerActiveSymbol = Symbol.for("jt.kyselySyncAuthorizerActive");
const disposeCallbacksSymbol = Symbol.for("jt.sqliteDisposeCallbacks");
// Admit up to 4 MiB of SQL plus variable-size bindings per enabled database.
// Candidate SQL and native/JS overhead are additional; retention scales with open handles.
type SqliteAuthorizer = Parameters<DatabaseSync["setAuthorizer"]>[0];
type SqliteDisposeReason = "close" | "replace";

type StatementCache = {
  statements: Map<string, StatementSync>;
  candidates: Set<string>;
  active: WeakSet<StatementSync>;
};

type StatementCacheOwner = DatabaseSync & {
  [statementCacheSymbol]?: StatementCache;
  [statementInvalidationSymbol]?: true;
  [statementCacheEnabledSymbol]?: true;
  [authorizerActiveSymbol]?: boolean;
  [disposeCallbacksSymbol]?: Set<(reason: SqliteDisposeReason) => void>;
};

/** Retire dependent native resources before this connection closes or is replaced. */
export function registerNodeSqliteDisposeCallback(
  db: DatabaseSync,
  callback: (reason: SqliteDisposeReason) => void,
): () => void {
  const owner: StatementCacheOwner = db;
  installStatementInvalidation(owner);
  const callbacks = (owner[disposeCallbacksSymbol] ??= new Set());
  callbacks.add(callback);
  return () => {
    callbacks.delete(callback);
  };
}

export function disposeNodeSqliteDependents(
  owner: StatementCacheOwner,
  reason: SqliteDisposeReason = "close",
): void {
  for (const callback of owner[disposeCallbacksSymbol] ?? []) {
    callback(reason);
  }
}

/** Drop cached Kysely state for a DatabaseSync. */
export function clearNodeSqliteKyselyCacheForDatabase(db: DatabaseSync): void {
  // Delete the database-owned cache before close so statements release their
  // native database backreferences instead of recreating the WeakMap leak.
  delete (db as DatabaseSync & { [statementCacheSymbol]?: unknown })[statementCacheSymbol];
  kyselyByDatabase.delete(db);
  queryErrorHandlerByDatabase.delete(db);
}

export function installStatementInvalidation(owner: StatementCacheOwner): void {
  if (owner[statementInvalidationSymbol]) {
    return;
  }
  if (typeof owner.setAuthorizer === "function") {
    const setAuthorizer = owner.setAuthorizer.bind(owner);
    Object.defineProperty(owner, "setAuthorizer", {
      configurable: true,
      writable: true,
      value(this: StatementCacheOwner, callback: SqliteAuthorizer): void {
        setAuthorizer(callback);
        this[authorizerActiveSymbol] = callback !== null;
        // Authorization is decided while compiling SQL. Drop all statements
        // after every successful transition, including removing an authorizer.
        delete this[statementCacheSymbol];
      },
    });
  }
  if (typeof owner.deserialize === "function") {
    const deserialize = owner.deserialize.bind(owner);
    Object.defineProperty(owner, "deserialize", {
      configurable: true,
      writable: true,
      value(this: StatementCacheOwner, ...args: Parameters<DatabaseSync["deserialize"]>): void {
        disposeNodeSqliteDependents(this, "replace");
        try {
          deserialize(...args);
        } finally {
          // Node finalizes all statements before attempting deserialization,
          // including failed attempts, so no cached object remains usable.
          delete this[statementCacheSymbol];
        }
      },
    });
  }
  for (const method of ["close", Symbol.dispose] as const) {
    if (typeof owner[method] === "function") {
      const dispose = owner[method].bind(owner);
      Object.defineProperty(owner, method, {
        configurable: true,
        writable: true,
        value(this: StatementCacheOwner): void {
          disposeNodeSqliteDependents(this);
          clearNodeSqliteKyselyCacheForDatabase(this);
          return dispose();
        },
      });
    }
  }
  Object.defineProperty(owner, statementInvalidationSymbol, {
    configurable: true,
    value: true,
  });
}

// The callback must consume the statement synchronously; active-use protection
// ends when it returns. Only the existing database owner enables retention.
