import { AsyncLocalStorage } from "node:async_hooks";
import path from "node:path";
import type { DatabaseSync } from "node:sqlite";
import { isMainThread } from "node:worker_threads";
import { resolveGlobalSingleton } from "../shared/global-singleton.js";

export type SqliteReaderOwner = {
  operation: string;
  ownerKind: "main" | "worker";
  actorId?: number;
};
type Connection = {
  id: number;
  path?: string;
  database: WeakRef<DatabaseSync>;
  owner: SqliteReaderOwner;
  openedAtMs: number;
};
const readerOwners = resolveGlobalSingleton(
  Symbol.for("jt.sqliteReaderOwners"),
  () => new AsyncLocalStorage<SqliteReaderOwner>(),
);
const connections = resolveGlobalSingleton(Symbol.for("jt.sqliteReaderConnections"), () => ({
  nextId: 0,
  byDatabase: new WeakMap<DatabaseSync, Connection>(),
  byPath: new Map<string, Map<number, Connection>>(),
  finalizer: new FinalizationRegistry<Connection>((connection) => forgetConnection(connection)),
}));

/** One database file's key: its absolute path. */
export function sqliteReaderDatabasePathKey(databasePath: string): string {
  return path.resolve(databasePath);
}

function boundedOperation(operation: string): string {
  const normalized = operation.trim();
  return (normalized || "sqlite reader").slice(0, 120);
}

function currentOwner(
  fallbackOperation: string,
  capturedOwner?: SqliteReaderOwner,
): SqliteReaderOwner {
  const inherited = capturedOwner ?? readerOwners.getStore();
  return {
    operation: boundedOperation(inherited?.operation ?? fallbackOperation),
    ownerKind: inherited?.ownerKind ?? (isMainThread ? "main" : "worker"),
    ...(inherited?.actorId !== undefined ? { actorId: inherited.actorId } : {}),
  };
}

function connectionFor(database: DatabaseSync): Connection {
  let connection = connections.byDatabase.get(database);
  if (!connection) {
    const now = Date.now();
    const location = database.location();
    connection = {
      id: ++connections.nextId,
      path: location ? sqliteReaderDatabasePathKey(location) : undefined,
      database: new WeakRef(database),
      owner: currentOwner("sqlite connection"),
      openedAtMs: now,
    };
    connections.byDatabase.set(database, connection);
    if (connection.path) {
      const entries = connections.byPath.get(connection.path) ?? new Map();
      entries.set(connection.id, connection);
      connections.byPath.set(connection.path, entries);
    }
    connections.finalizer.register(database, connection, connection);
  }
  return connection;
}

/** Forget observations only; explicit reader custody belongs to its caller. */
function forgetConnection(connection: Connection): void {
  if (connection.path) {
    const entries = connections.byPath.get(connection.path);
    entries?.delete(connection.id);
    if (entries?.size === 0) {
      connections.byPath.delete(connection.path);
    }
  }
  const database = connection.database.deref();
  if (database && connections.byDatabase.get(database) === connection) {
    connections.byDatabase.delete(database);
  }
  connections.finalizer.unregister(connection);
}

/** Register weak metadata without replacing native methods or acquiring lifecycle custody. */
export function registerSqliteReaderConnection(database: DatabaseSync): void {
  if (database.isOpen) {
    connectionFor(database);
  }
}
