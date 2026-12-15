import { getSafeLocalStorage } from "../lib/local-storage.ts";

export type SectionSort = "recency" | "manual";
export type SectionId = "pinned" | "recents";

const SORT_STORAGE_KEY = "jt:conversations:sort";
const UNREAD_STORAGE_KEY = "jt:conversations:unread";
const ACTIVE_STORAGE_KEY = "jt:conversations:active";

function readJson<T>(key: string): T | null {
  try {
    const raw = getSafeLocalStorage()?.getItem(key);
    return raw ? (JSON.parse(raw) as T) : null;
  } catch {
    return null;
  }
}

function writeJson(key: string, value: unknown): void {
  try {
    getSafeLocalStorage()?.setItem(key, JSON.stringify(value));
  } catch {
    // Storage may be unavailable or full; the in-memory value still applies.
  }
}

export function loadStoredSectionSort(): Record<SectionId, SectionSort> {
  const stored = readJson<Partial<Record<SectionId, SectionSort>>>(SORT_STORAGE_KEY) ?? {};
  return {
    pinned: stored.pinned === "manual" ? "manual" : "recency",
    recents: stored.recents === "manual" ? "manual" : "recency",
  };
}

export function saveStoredSectionSort(sort: Record<SectionId, SectionSort>): void {
  writeJson(SORT_STORAGE_KEY, sort);
}

export function loadStoredUnread(): Set<string> {
  const stored = readJson<string[]>(UNREAD_STORAGE_KEY);
  return new Set(Array.isArray(stored) ? stored.filter((id) => typeof id === "string") : []);
}

export function saveStoredUnread(unread: ReadonlySet<string>): void {
  writeJson(UNREAD_STORAGE_KEY, [...unread]);
}

export function loadStoredRecentOrder(): string[] {
  const stored = readJson<unknown>("jt:conversations:recent-order");
  return Array.isArray(stored) ? [...new Set(stored.filter((id): id is string => typeof id === "string"))] : [];
}

export function saveStoredRecentOrder(order: string[]): void {
  writeJson("jt:conversations:recent-order", order);
}

export function loadStoredActiveConversation(): string | null {
  const stored = readJson<unknown>(ACTIVE_STORAGE_KEY);
  return typeof stored === "string" && stored.trim() ? stored : null;
}

export function saveStoredActiveConversation(id: string): void {
  writeJson(ACTIVE_STORAGE_KEY, id);
}
