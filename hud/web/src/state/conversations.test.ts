import { beforeEach, describe, expect, it, vi } from "vitest";
import type { Client } from "../client";
import type { Thread } from "../protocol/v2/Thread";
import type { ThreadSearchResponse } from "../protocol/v2/ThreadSearchResponse";
import { Conversations, PINNED_SECTION_ID } from "./conversations";

beforeEach(() => localStorage.clear());

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (error: Error) => void;
  const promise = new Promise<T>((yes, no) => { resolve = yes; reject = no; });
  return { promise, resolve, reject };
}

function searchPage(ids: string[], nextCursor: string | null = null): ThreadSearchResponse {
  return {
    data: ids.map((id) => ({ thread: { id, name: id, preview: "" } as Thread, snippet: "" })),
    nextCursor,
    backwardsCursor: null,
  };
}

function setup(count = 55) {
  const recents = Array.from({ length: count }, (_, i) => ({ id: `r${i}`, name: `Recent ${i}`, preview: "" } as Thread));
  const pinned = ["p0", "p1"].map((id) => ({ id, name: id, preview: "" } as Thread));
  const positions = new Map([["p0", 0], ["p1", 1]]);
  const request = vi.fn(async (method: string, params: Record<string, unknown>) => {
    if (method === "thread/metadata/update") {
      positions.set(String(params.threadId), Number(params.sectionPosition));
      return {};
    }
    if (method !== "thread/list") throw new Error(`Unexpected request: ${method}`);
    const rows = params.sectionId === PINNED_SECTION_ID ? [...pinned] : [...recents];
    if (params.sortKey === "section_position") rows.sort((a, b) => positions.get(a.id)! - positions.get(b.id)!);
    const start = Number(params.cursor ?? 0);
    const end = start + Number(params.limit);
    return { data: rows.slice(start, end), nextCursor: end < rows.length ? String(end) : null };
  });
  const client = { request } as unknown as Client;
  return { list: new Conversations(client, () => {}), client, request, recents };
}

describe("section ordering", () => {
  it("lets a Recents page finish while Pinned's sort changes, retaining the next cursor", async () => {
    const { list, request, recents } = setup(101);
    await list.load();
    const original = request.getMockImplementation()!;
    const page = deferred<{ data: Thread[]; nextCursor: string | null }>();
    request.mockImplementation((method, params) => params.cursor === "50" ? page.promise : original(method, params));
    const loading = list.loadMore();
    await list.setSort("pinned", "manual");
    expect(list.state().loadingRecents).toBe(true);
    page.resolve({ data: recents.slice(50, 100), nextCursor: "100" });
    await loading;
    await list.loadMore();
    expect(list.state().recents.map((row) => row.id)).toEqual(recents.map((thread) => thread.id));
    expect(list.state().hasMoreRecents).toBe(false);
  });

  it.each(["manual", "recency"] as const)("keeps expanded %s Recents when Pinned changes", async (sort) => {
    const { list } = setup(51);
    await list.setSort("recents", sort);
    await list.loadMore();
    const expanded = list.state().recents;
    expect(expanded).toHaveLength(51);
    await list.setSort("pinned", "manual");
    expect(list.state().recents).toEqual(expanded);
    await list.reorderSection("pinned", ["p1", "p0"]);
    expect(list.state().recents).toEqual(expanded);
    expect(list.state().pinned.map((row) => row.id)).toEqual(["p1", "p0"]);
  });

  it.each(["typed", "spoken"] as const)("keeps expanded Recents after a %s user turn", async (kind) => {
    const { list, recents } = setup(51);
    await list.load();
    await list.loadMore();
    expect(list.state().recents).toHaveLength(51);

    recents.unshift({ id: "new", name: "New", preview: "" } as Thread);
    if (kind === "typed") {
      list.apply({ method: "item/completed", params: {
        threadId: "r0", turnId: "turn", completedAtMs: 0,
        item: { type: "userMessage", id: "message", clientId: null, content: [{ type: "text", text: "hello", text_elements: [] }] },
      } });
    } else {
      list.apply({ method: "thread/voice/item/completed", params: {
        threadId: "r0",
        item: { type: "transcriptSegment", id: "segment", voiceSessionId: "session",
          createdAtMs: 0n, role: "user", text: "hello" },
      } });
    }
    await vi.waitFor(() => expect(list.state().recents).toHaveLength(52));
    expect(list.state().recents.map((row) => row.id)).toContain("r50");
    expect(list.state().hasMoreRecents).toBe(false);

    await list.setSort("recents", "recency");
    expect(list.state().recents).toHaveLength(50);
    expect(list.state().hasMoreRecents).toBe(true);
  });

  it("keeps a requested Recents page when a user turn interrupts its load", async () => {
    const { list, request, recents } = setup(51);
    await list.load();
    const original = request.getMockImplementation()!;
    const pending = deferred<{ data: Thread[]; nextCursor: string | null }>();
    let secondPageCalls = 0;
    request.mockImplementation((method, params) => {
      if (params.cursor === "50" && ++secondPageCalls === 1) return pending.promise;
      return original(method, params);
    });

    const more = list.loadMore();
    list.apply({ method: "item/completed", params: {
      threadId: "r0", turnId: "turn", completedAtMs: 0,
      item: { type: "userMessage", id: "message", clientId: null, content: [{ type: "text", text: "hello", text_elements: [] }] },
    } });
    await vi.waitFor(() => expect(list.state().recents).toHaveLength(51));
    pending.resolve({ data: recents.slice(50), nextCursor: null });
    await more;
    expect(secondPageCalls).toBe(2);
    expect(list.state().hasMoreRecents).toBe(false);
  });

  it("continues from the refreshed cursor after preserving two Recents pages", async () => {
    const { list, recents } = setup(101);
    await list.load();
    await list.loadMore();
    recents.unshift({ id: "new", name: "New", preview: "" } as Thread);
    list.apply({ method: "item/completed", params: {
      threadId: "r0", turnId: "turn", completedAtMs: 0,
      item: { type: "userMessage", id: "message", clientId: null, content: [{ type: "text", text: "hello", text_elements: [] }] },
    } });
    await vi.waitFor(() => expect(list.state().recents[0].id).toBe("new"));
    expect(list.state().recents).toHaveLength(100);
    expect(list.state().hasMoreRecents).toBe(true);
    await list.loadMore();
    expect(list.state().recents).toHaveLength(102);
    expect(list.state().recents.at(-1)?.id).toBe("r100");
    expect(list.state().hasMoreRecents).toBe(false);
  });

  // An older conversation that becomes recent shifts later pages, so one row repeats.
  function moveToTop(recents: Thread[], id: string): void {
    recents.unshift(...recents.splice(recents.findIndex((thread) => thread.id === id), 1));
  }

  it("fills an opened page without fetching extra rows when two pages overlap", async () => {
    const { list, request, recents } = setup(300);
    await list.load();
    moveToTop(recents, "r120");
    await list.loadMore();
    expect(list.state().recents).toHaveLength(100);
    expect(request).toHaveBeenCalledWith("thread/list", expect.objectContaining({ cursor: "100", limit: 1 }));
    await list.load();
    expect(list.state().recents).toHaveLength(100);
    await list.loadMore();
    expect(list.state().recents).toHaveLength(150);
  });

  it("keeps the requested depth when pages overlap during a refresh", async () => {
    const { list, request, recents } = setup(300);
    await list.load();
    await list.loadMore();
    const original = request.getMockImplementation()!;
    let moved = false;
    request.mockImplementation(async (method, params) => {
      const page = await original(method, params);
      if (!moved && params.sectionId !== PINNED_SECTION_ID) {
        moved = true;
        moveToTop(recents, "r250");
      }
      return page;
    });
    await list.load();
    expect(list.state().recents).toHaveLength(100);
    expect(request).toHaveBeenCalledWith("thread/list", expect.objectContaining({ cursor: "100", limit: 1 }));
    await list.load();
    expect(list.state().recents).toHaveLength(100);
  });

  it("does not count retrying an interrupted page as another Show more", async () => {
    const { list, request, recents } = setup(151);
    await list.load();
    const original = request.getMockImplementation()!;
    const pending = deferred<{ data: Thread[]; nextCursor: string | null }>();
    let secondPageCalls = 0;
    request.mockImplementation((method, params) => {
      if (params.cursor === "50") {
        secondPageCalls += 1;
        if (secondPageCalls === 1) return pending.promise;
        if (secondPageCalls === 2) return Promise.reject(new Error("offline"));
      }
      return original(method, params);
    });
    const more = list.loadMore();
    list.apply({ method: "item/completed", params: {
      threadId: "r0", turnId: "turn", completedAtMs: 0,
      item: { type: "userMessage", id: "message", clientId: null, content: [{ type: "text", text: "hello", text_elements: [] }] },
    } });
    await vi.waitFor(() => expect(list.state().error).toBe("offline"));
    pending.resolve({ data: recents.slice(50, 100), nextCursor: "100" });
    await more;
    await list.loadMore();
    expect(list.state().recents).toHaveLength(100);
    await list.load();
    expect(list.state().recents).toHaveLength(100);
  });

  it("returns expanded automatic Recents to one page when the sort changes", async () => {
    const { list } = setup(300);
    await list.load();
    await list.loadMore();
    await list.loadMore();
    await list.setSort("recents", "recency");
    expect(list.state().recents).toHaveLength(50);
  });

  it("keeps the unloaded tail and restores manual order after switching modes and reloading", async () => {
    const { list, client, request } = setup();
    await list.load();
    const order = list.state().recents.map((row) => row.id);
    [order[0], order[1]] = [order[1], order[0]];
    await list.reorderSection("recents", order);
    expect(list.state().sort).toEqual({ pinned: "recency", recents: "manual" });
    expect(list.state().recents.map((row) => row.id)).toEqual(order);
    expect(list.state().hasMoreRecents).toBe(true);
    await list.loadMore();
    expect(list.state().recents.map((row) => row.id)).toEqual([...order, "r50", "r51", "r52", "r53", "r54"]);
    expect(list.state().hasMoreRecents).toBe(false);
    expect(request.mock.calls.some(([method]) => method === "thread/metadata/update")).toBe(false);

    await list.setSort("recents", "recency");
    expect(list.state().recents.slice(0, 2).map((row) => row.id)).toEqual(["r0", "r1"]);
    await list.setSort("recents", "manual");
    expect(list.state().recents.map((row) => row.id)).toEqual(order);
    const reloaded = new Conversations(client, () => {});
    await reloaded.load();
    expect(reloaded.state().sort.recents).toBe("manual");
    expect(reloaded.state().recents.map((row) => row.id)).toEqual(order);
  });

  it("keeps each section's order independent and includes newly discovered conversations", async () => {
    const { list, recents } = setup(3);
    await list.load();
    await list.reorderSection("recents", ["r2", "r0", "r1"]);
    await list.reorderSection("pinned", ["p1", "p0"]);
    await list.setSort("pinned", "recency");
    await list.setSort("pinned", "manual");
    recents.unshift({ id: "new", name: "New", preview: "" } as Thread);
    await list.load();
    expect(list.state().pinned.map((row) => row.id)).toEqual(["p1", "p0"]);
    expect(list.state().recents.map((row) => row.id)).toEqual(["r2", "r0", "r1", "new"]);
  });
});

it("loads search matches beyond the first 50 using the server cursor", async () => {
  const rows = Array.from({ length: 51 }, (_, i) => ({ id: `s${i}`, name: `Match ${i}`, preview: "" } as Thread));
  const request = vi.fn(async (_method: string, params: Record<string, unknown>) => ({
    data: (params.cursor ? rows.slice(50) : rows.slice(0, 50)).map((thread) => ({ thread })),
    nextCursor: params.cursor ? null : "search-page-2",
  }));
  const list = new Conversations({ request } as unknown as Client, () => {});
  await list.search("match");
  expect(list.state().search?.rows).toHaveLength(50);
  await list.loadMore();
  expect(list.state().search?.rows.map((row) => row.id)).toEqual(rows.map((row) => row.id));
  expect(request).toHaveBeenLastCalledWith("thread/search", expect.objectContaining({
    searchTerm: "match", cursor: "search-page-2", archived: false, limit: 50,
  }));
});

describe("search pagination ownership", () => {
  function setupSearch() {
    const pages: ReturnType<typeof deferred<ThreadSearchResponse>>[] = [];
    const request = vi.fn((method: string) => {
      if (method !== "thread/search") return Promise.resolve({ data: [], nextCursor: null });
      const page = deferred<ThreadSearchResponse>();
      pages.push(page);
      return page.promise;
    });
    const list = new Conversations({ request } as unknown as Client, () => {});
    return { list, pages, request };
  }

  it("prevents duplicate requests and retries a failed page without losing rows or cursor", async () => {
    const { list, pages, request } = setupSearch();
    const first = list.search("match");
    expect(list.state().search).toMatchObject({ rows: [], loading: true });
    await list.loadMore();
    expect(pages).toHaveLength(1);
    pages[0].resolve(searchPage(["a"], "next"));
    await first;
    const more = list.loadMore();
    await list.loadMore();
    expect(pages).toHaveLength(2);
    pages[1].reject(new Error("offline"));
    await more;
    expect(list.state().search).toMatchObject({ hasMore: true, loading: false, error: "offline" });
    expect(list.state().search?.rows.map((row) => row.id)).toEqual(["a"]);
    const retry = list.loadMore();
    expect(request).toHaveBeenLastCalledWith("thread/search", expect.objectContaining({ cursor: "next" }));
    pages[2].resolve(searchPage(["a", "b"]));
    await retry;
    expect(list.state().search).toMatchObject({ hasMore: false, loading: false, error: null });
    expect(list.state().search?.rows.map((row) => row.id)).toEqual(["a", "b"]);
    await list.loadMore();
    expect(pages).toHaveLength(3);
  });

  it.each(["success", "failure"])("ignores an old page's %s even when the same query is entered again", async (outcome) => {
    const { list, pages } = setupSearch();
    const first = list.search("match");
    pages[0].resolve(searchPage(["a"], "next"));
    await first;
    const old = list.loadMore();
    await list.search("");
    const current = list.search("match");
    if (outcome === "success") pages[1].resolve(searchPage(["stale"]));
    else pages[1].reject(new Error("stale error"));
    await old;
    expect(list.state().search).toMatchObject({ rows: [], loading: true, error: null });
    pages[2].resolve(searchPage(["current"]));
    await current;
    expect(list.state().search?.rows.map((row) => row.id)).toEqual(["current"]);
  });

  it("keeps active search pages out of a later archived search", async () => {
    const { list, pages, request } = setupSearch();
    const active = list.search("match");
    await list.setShowArchived(true);
    expect(list.state().search).toBeNull();
    const archived = list.search("match");
    expect(request).toHaveBeenLastCalledWith("thread/search", expect.objectContaining({ archived: true, cursor: undefined }));
    pages[0].resolve(searchPage(["active"], "active-next"));
    await active;
    expect(list.state().search).toMatchObject({ rows: [], loading: true });
    pages[1].resolve(searchPage(["archived"]));
    await archived;
    expect(list.state().search?.rows).toMatchObject([{ id: "archived", archived: true }]);
  });
});

it("recognizes a typed first message and refreshes its sidebar row", async () => {
  const { list, recents } = setup(0);
  list.setActive("new", true);
  expect(list.isEmpty("new")).toBe(true);
  expect(list.state().recents[0].draft).toBe(true);
  recents.push({ id: "new", name: null, preview: "hello" } as Thread);
  list.apply({ method: "item/completed", params: {
    threadId: "new", turnId: "turn", completedAtMs: 0,
    item: { type: "userMessage", id: "message", clientId: null, content: [{ type: "text", text: "hello", text_elements: [] }] },
  } });
  expect(list.isEmpty("new")).toBe(false);
  await vi.waitFor(() => expect(list.state().recents[0]).toMatchObject({ id: "new", title: "hello", draft: false }));
});

it("does not mistake a conversation outside the loaded page for an empty one", async () => {
  const { list } = setup();
  await list.load();
  list.setActive("r54");
  expect(list.isListed("r54")).toBe(false);
  expect(list.isEmpty("r54")).toBe(false);
  expect(list.state().recents.some((row) => row.draft)).toBe(false);
});
