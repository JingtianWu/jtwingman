/**
 * Test fetch resolver that bypasses mocked global fetch when Browser tests need
 * a real HTTP client.
 */
import { createRequire } from "node:module";

type FetchLike = ((input: string | URL, init?: RequestInit) => Promise<Response>) & {
  mock?: unknown;
};

/** Fetch shape used by Browser integration test helpers. */
export type BrowserTestFetch = (input: string | URL, init?: RequestInit) => Promise<Response>;

function isUsableFetch(value: unknown): value is FetchLike {
  return typeof value === "function" && !("mock" in (value as FetchLike));
}

function loadBrowserTestUndici(): typeof import("undici") {
  const require = createRequire(import.meta.url);
  const vitest = (globalThis as { vi?: { doUnmock?: (id: string) => void } }).vi;
  vitest?.doUnmock?.("undici/index.js");
  try {
    delete require.cache[require.resolve("undici/index.js")];
  } catch {
    // Best-effort cache bust for shared-thread test workers.
  }
  return require("undici/index.js") as typeof import("undici");
}

/** Owns the real HTTP client's connections until the test closes them. */
export function createBrowserTestClient() {
  const undici = loadBrowserTestUndici();
  const dispatcher = new undici.Agent();
  const fetch: typeof undici.fetch = (input, init) => undici.fetch(input, { ...init, dispatcher });
  return { fetch, close: () => dispatcher.close() };
}

/** Adds the backend's bearer token (`JT_BROWSER_TOKEN`) unless the caller set Authorization. */
function withControlToken(init?: RequestInit): RequestInit | undefined {
  const token = process.env.JT_BROWSER_TOKEN?.trim();
  if (!token) {
    return init;
  }
  const headers = new Headers(init?.headers);
  if (!headers.has("authorization")) {
    headers.set("authorization", `Bearer ${token}`);
  }
  return { ...init, headers };
}

/** Returns undici fetch when usable, falling back to an unmocked global fetch. */
export function getBrowserTestFetch(): BrowserTestFetch {
  const { fetch } = loadBrowserTestUndici();
  if (isUsableFetch(fetch)) {
    return (input, init) => fetch(input, withControlToken(init) as Parameters<typeof fetch>[1]);
  }
  if (isUsableFetch(globalThis.fetch)) {
    return (input, init) => globalThis.fetch(input, withControlToken(init));
  }
  throw new TypeError("fetch is not a function");
}
