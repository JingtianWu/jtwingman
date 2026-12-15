import type { Client } from "../client";
import type { ServerNotification } from "../protocol/ServerNotification";
import type { Thread } from "../protocol/v2/Thread";
import type { ThreadListResponse } from "../protocol/v2/ThreadListResponse";
import type { ThreadMetadataUpdateResponse } from "../protocol/v2/ThreadMetadataUpdateResponse";
import type { ThreadSearchResponse } from "../protocol/v2/ThreadSearchResponse";
import {
  loadStoredSectionSort,
  loadStoredUnread,
  saveStoredSectionSort,
  saveStoredUnread,
  loadStoredRecentOrder,
  saveStoredRecentOrder,
  type SectionId,
  type SectionSort,
} from "../conversations/page-state.ts";
import { applyStoredOrder } from "../conversations/ordering.ts";

/// The backend's pinned section.
export const PINNED_SECTION_ID = "01984de2-8f74-7c91-a3b2-5c5e937cf318";
const PAGE_SIZE = 50;
const NEW_CONVERSATION_TITLE = "New conversation";

export type ConversationRow = {
  id: string;
  title: string;
  /// When it was last active, in Unix seconds; null for a conversation with no message yet.
  activeAt: number | null;
  pinned: boolean;
  archived: boolean;
  unread: boolean;
  active: boolean;
  /// A conversation that has no message yet and therefore no row of its own.
  draft: boolean;
};

export type ConversationListState = {
  pinned: ConversationRow[];
  recents: ConversationRow[];
  hasMoreRecents: boolean;
  loadingRecents: boolean;
  /// Search results replace the sections while a term is set.
  search: { term: string; rows: ConversationRow[]; hasMore: boolean; loading: boolean; error: string | null } | null;
  showArchived: boolean;
  sort: Record<SectionId, SectionSort>;
  activeId: string | null;
  error: string | null;
};

type SearchState = {
  term: string;
  archived: boolean;
  threads: Thread[];
  nextCursor: string | null;
  loading: boolean;
  error: string | null;
};

function rowTitle(thread: Thread): string {
  return thread.name?.trim() || thread.preview.trim() || NEW_CONVERSATION_TITLE;
}

// The list of conversations: pages from the backend, the pinned section, and the
// HUD-side pieces (unread marks and the sort choice per section).
export class Conversations {
  private pinnedThreads: Thread[] = [];
  private recentThreads: Thread[] = [];
  private nextCursor: string | null = null;
  private loadingRecents = false;
  private searchState: SearchState | null = null;
  private unread = loadStoredUnread();
  private sort = loadStoredSectionSort();
  private showArchived = false;
  private activeId: string | null = null;
  private emptyId: string | null = null;
  private error: string | null = null;
  private recentOrder = loadStoredRecentOrder();
  private manualRecentLimit = PAGE_SIZE;
  // Number of rows the reader has requested in automatic sorting.
  private autoRecentLimit = PAGE_SIZE;
  private recentsGeneration = 0;
  private pinnedGeneration = 0;
  private reloadingRecents = false;
  private reorderQueue: Promise<void> = Promise.resolve();
  private sortVersion: Record<SectionId, number> = { pinned: 0, recents: 0 };

  constructor(
    private client: Client,
    private onChange: () => void,
  ) {}

  state(): ConversationListState {
    const row = (thread: Thread, pinned: boolean): ConversationRow => ({
      id: thread.id,
      title: rowTitle(thread),
      activeAt: thread.recencyAt ?? thread.updatedAt ?? null,
      pinned,
      archived: this.showArchived,
      unread: this.unread.has(thread.id),
      active: thread.id === this.activeId,
      draft: false,
    });
    const pinned = this.pinnedThreads.map((thread) => row(thread, true));
    const recents = (this.manualRecents ? this.recentThreads.slice(0, this.manualRecentLimit) : this.recentThreads)
      .map((thread) => row(thread, false));
    // Keep the empty conversation reachable even while another conversation is open.
    if (
      this.emptyId &&
      !this.showArchived &&
      !this.searchState &&
      !pinned.some((item) => item.id === this.emptyId) &&
      !this.recentThreads.some((item) => item.id === this.emptyId)
    ) {
      recents.unshift({
        id: this.emptyId,
        title: NEW_CONVERSATION_TITLE,
        activeAt: null,
        pinned: false,
        archived: false,
        unread: false,
        active: this.emptyId === this.activeId,
        draft: true,
      });
    }
    return {
      pinned,
      recents,
      hasMoreRecents: this.manualRecents ? this.manualRecentLimit < this.recentThreads.length : this.nextCursor !== null,
      loadingRecents: this.loadingRecents,
      search: this.searchState
        ? {
            term: this.searchState.term,
            rows: this.searchState.threads.map((thread) => row(thread, false)),
            hasMore: this.searchState.nextCursor !== null,
            loading: this.searchState.loading,
            error: this.searchState.error,
          }
        : null,
      showArchived: this.showArchived,
      sort: { ...this.sort },
      activeId: this.activeId,
      error: this.error,
    };
  }

  /// The conversation the right panel shows.
  setActive(id: string | null, empty = false): void {
    this.activeId = id;
    if (empty) this.emptyId = id;
    if (id && this.unread.delete(id)) {
      saveStoredUnread(this.unread);
    }
    this.onChange();
  }

  isEmpty(id: string): boolean {
    return id === this.emptyId;
  }

  get emptyThreadId(): string | null {
    return this.emptyId;
  }

  messageAccepted(id: string): void {
    if (this.emptyId === id) {
      this.emptyId = null;
      this.onChange();
    }
  }

  isListed(id: string): boolean {
    return (
      this.pinnedThreads.some((thread) => thread.id === id) ||
      this.recentThreads.some((thread) => thread.id === id)
    );
  }

  async load(): Promise<void> {
    await Promise.all([this.loadPinned(), this.loadRecents()]);
  }

  private async loadPinned(): Promise<void> {
    const generation = ++this.pinnedGeneration;
    this.error = null;
    try {
      const pinned = await this.fetchPinned();
      if (generation !== this.pinnedGeneration) return;
      this.pinnedThreads = pinned;
    } catch (error) {
      if (generation !== this.pinnedGeneration) return;
      this.error = errorText(error);
    }
    this.onChange();
  }

  private async loadRecents(): Promise<void> {
    const generation = ++this.recentsGeneration;
    this.reloadingRecents = true;
    this.loadingRecents = false;
    this.error = null;
    try {
      const recents = this.manualRecents
        ? { data: applyStoredOrder(await this.fetchAll("recents"), this.recentOrder), nextCursor: null }
        : await this.fetchRecentRows([], null, this.autoRecentLimit, generation);
      if (generation !== this.recentsGeneration || recents === null) return;
      this.recentThreads = recents.data;
      this.nextCursor = recents.nextCursor ?? null;
    } catch (error) {
      if (generation !== this.recentsGeneration) return;
      this.error = errorText(error);
    }
    this.reloadingRecents = false;
    this.onChange();
  }

  async loadMore(): Promise<void> {
    if (this.searchState) {
      if (this.searchState.nextCursor !== null) await this.loadSearchPage(this.searchState);
      return;
    }
    if (this.reloadingRecents || this.loadingRecents) return;
    if (this.manualRecents) {
      this.manualRecentLimit += PAGE_SIZE;
      this.onChange();
      return;
    }
    if (this.nextCursor === null) {
      return;
    }
    const generation = this.recentsGeneration;
    const previousLimit = this.autoRecentLimit;
    if (this.recentThreads.length >= this.autoRecentLimit) {
      this.autoRecentLimit += PAGE_SIZE;
    }
    this.loadingRecents = true;
    this.onChange();
    try {
      const recents = await this.fetchRecentRows(this.recentThreads, this.nextCursor, this.autoRecentLimit, generation);
      if (generation !== this.recentsGeneration || recents === null) return;
      this.recentThreads = recents.data;
      this.nextCursor = recents.nextCursor;
    } catch (error) {
      if (generation !== this.recentsGeneration) return;
      this.autoRecentLimit = previousLimit;
      this.error = errorText(error);
    }
    this.loadingRecents = false;
    this.onChange();
  }

  async setShowArchived(show: boolean): Promise<void> {
    if (show !== this.showArchived) this.autoRecentLimit = PAGE_SIZE;
    this.showArchived = show;
    this.searchState = null;
    await this.load();
  }

  async search(term: string): Promise<void> {
    const trimmed = term.trim();
    const search: SearchState | null = trimmed
      ? { term: trimmed, archived: this.showArchived, threads: [], nextCursor: null, loading: false, error: null }
      : null;
    this.searchState = search;
    if (search) {
      await this.loadSearchPage(search);
    } else {
      this.onChange();
    }
  }

  private async loadSearchPage(search: SearchState): Promise<void> {
    if (search.loading) return;
    search.loading = true;
    search.error = null;
    this.onChange();
    try {
      const result = await this.client.request<ThreadSearchResponse>("thread/search", {
        searchTerm: search.term,
        archived: search.archived,
        sortKey: "recency_at",
        sortDirection: "desc",
        limit: PAGE_SIZE,
        cursor: search.nextCursor ?? undefined,
      });
      if (this.searchState !== search) return;
      const threads = new Map(search.threads.map((thread) => [thread.id, thread]));
      for (const hit of result.data) threads.set(hit.thread.id, hit.thread);
      search.threads = [...threads.values()];
      search.nextCursor = result.nextCursor ?? null;
    } catch (error) {
      if (this.searchState !== search) return;
      search.error = errorText(error);
    } finally {
      search.loading = false;
      if (this.searchState === search) this.onChange();
    }
  }

  async setSort(section: SectionId, sort: SectionSort): Promise<void> {
    this.sortVersion[section] += 1;
    this.sort[section] = sort;
    saveStoredSectionSort(this.sort);
    if (section === "pinned") {
      await this.loadPinned();
    } else {
      this.manualRecentLimit = PAGE_SIZE;
      this.autoRecentLimit = PAGE_SIZE;
      await this.loadRecents();
    }
  }

  async rename(id: string, name: string): Promise<void> {
    await this.client.request("thread/name/set", { threadId: id, name });
    for (const thread of this.allThreads()) {
      if (thread.id === id) {
        thread.name = name;
      }
    }
    this.onChange();
  }

  /// Pins at the end of the pinned section, in the order the reader sees it.
  async pin(id: string): Promise<void> {
    const position = this.pinnedThreads.length;
    await this.client.request<ThreadMetadataUpdateResponse>("thread/metadata/update", {
      threadId: id,
      sectionId: PINNED_SECTION_ID,
      sectionPosition: position,
    });
    await this.load();
  }

  async unpin(id: string): Promise<void> {
    await this.client.request<ThreadMetadataUpdateResponse>("thread/metadata/update", {
      threadId: id,
      sectionId: null,
    });
    await this.load();
  }

  /// Save a section's visible arrangement without dropping its unloaded tail.
  reorderSection(section: SectionId, orderedIds: string[]): Promise<void> {
    const version = ++this.sortVersion[section];
    this.reorderQueue = this.reorderQueue.then(async () => {
      try {
        const all = await this.fetchAll(section);
        const natural = section === "recents" && this.sort.recents === "manual"
          ? applyStoredOrder(all, this.recentOrder) : all;
        const ordered = applyStoredOrder(natural, orderedIds);
        if (section === "pinned") {
          for (const [position, thread] of ordered.entries()) {
            await this.client.request<ThreadMetadataUpdateResponse>("thread/metadata/update", {
              threadId: thread.id, sectionPosition: position,
            });
          }
        } else {
          this.recentOrder = ordered.map((thread) => thread.id);
          saveStoredRecentOrder(this.recentOrder);
          this.manualRecentLimit = Math.max(PAGE_SIZE, orderedIds.length);
        }
        if (this.sortVersion[section] === version) {
          this.sort[section] = "manual";
          saveStoredSectionSort(this.sort);
        }
      } catch (error) {
        this.error = errorText(error);
        this.onChange();
        return;
      }
      await (section === "pinned" ? this.loadPinned() : this.loadRecents());
    });
    return this.reorderQueue;
  }

  async archive(id: string): Promise<void> {
    await this.client.request("thread/archive", { threadId: id });
    this.remove(id);
  }

  async unarchive(id: string): Promise<void> {
    await this.client.request("thread/unarchive", { threadId: id });
    this.remove(id);
  }

  async delete(id: string): Promise<void> {
    await this.client.request("thread/delete", { threadId: id });
    this.remove(id);
  }

  setUnread(id: string, unread: boolean): void {
    if (unread) {
      this.unread.add(id);
    } else {
      this.unread.delete(id);
    }
    saveStoredUnread(this.unread);
    this.onChange();
  }

  apply(notification: ServerNotification): void {
    switch (notification.method) {
      case "thread/archived":
      case "thread/unarchived":
      case "thread/deleted":
        if (this.isListed(notification.params.threadId)) {
          void this.load();
        }
        break;
      case "thread/name/updated":
        for (const thread of this.allThreads()) {
          if (thread.id === notification.params.threadId) {
            thread.name = notification.params.threadName ?? null;
          }
        }
        this.onChange();
        break;
      case "thread/voice/item/completed": {
        // The user's turn moves a conversation to the top, and gives a new one its row.
        const item = notification.params.item;
        if (item.type === "transcriptSegment" && item.role === "user" && item.text.trim()) {
          this.messageAccepted(notification.params.threadId);
          void this.load();
        }
        break;
      }
      case "item/completed":
        if (notification.params.item.type === "userMessage") {
          this.messageAccepted(notification.params.threadId);
          void this.load();
        }
        break;
      default:
        break;
    }
  }

  private remove(id: string): void {
    this.pinnedThreads = this.pinnedThreads.filter((thread) => thread.id !== id);
    this.recentThreads = this.recentThreads.filter((thread) => thread.id !== id);
    if (this.searchState) this.searchState.threads = this.searchState.threads.filter((thread) => thread.id !== id);
    this.onChange();
  }

  private allThreads(): Thread[] {
    return [...this.pinnedThreads, ...this.recentThreads, ...(this.searchState?.threads ?? [])];
  }

  private async fetchPinned(): Promise<Thread[]> {
    if (this.showArchived) {
      return [];
    }
    return this.fetchAll("pinned");
  }

  private get manualRecents(): boolean {
    return !this.showArchived && this.sort.recents === "manual";
  }

  private async fetchAll(section: SectionId): Promise<Thread[]> {
    const manual = section === "pinned" && this.sort.pinned === "manual";
    const params = {
      sectionId: section === "pinned" ? PINNED_SECTION_ID : null,
      sortKey: manual ? "section_position" : "recency_at",
      sortDirection: manual ? "asc" : "desc",
      archived: false,
      limit: PAGE_SIZE,
    };
    const threads = new Map<string, Thread>();
    const cursors = new Set<string>();
    let cursor: string | undefined;
    do {
      const page = await this.client.request<ThreadListResponse>("thread/list", { ...params, cursor });
      for (const thread of page.data) threads.set(thread.id, thread);
      cursor = page.nextCursor ?? undefined;
      if (cursor && cursors.has(cursor)) throw new Error("Could not finish loading the conversation order.");
      if (cursor) cursors.add(cursor);
    } while (cursor);
    return [...threads.values()];
  }

  private fetchRecents(cursor: string | null, limit: number): Promise<ThreadListResponse> {
    return this.client.request<ThreadListResponse>("thread/list", {
      sectionId: this.showArchived ? undefined : null,
      sortKey: "recency_at",
      sortDirection: "desc",
      archived: this.showArchived,
      cursor: cursor ?? undefined,
      limit,
    });
  }

  private async fetchRecentRows(
    loaded: Thread[],
    cursor: string | null,
    limit: number,
    generation: number,
  ): Promise<{ data: Thread[]; nextCursor: string | null } | null> {
    const threads = new Map(loaded.map((thread) => [thread.id, thread]));
    if (threads.size >= limit) return { data: [...threads.values()], nextCursor: cursor };
    const cursors = new Set<string>();
    do {
      const previousCursor = cursor;
      const page = await this.fetchRecents(cursor, Math.min(PAGE_SIZE, limit - threads.size));
      if (generation !== this.recentsGeneration) return null;
      for (const thread of page.data) threads.set(thread.id, thread);
      cursor = page.nextCursor ?? null;
      if (cursor && (cursor === previousCursor || cursors.has(cursor))) {
        throw new Error("Could not finish loading recent conversations.");
      }
      if (cursor) cursors.add(cursor);
    } while (cursor && threads.size < limit);
    return { data: [...threads.values()], nextCursor: cursor };
  }
}

function errorText(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}
