import type { Conversation, ConversationSnapshot } from "./conversation";
import { getSessionCacheValue, setSessionCacheValue } from "../chat/session-cache";
import type { ChatSessionScrollPosition } from "../chat/scroll";
import type { ThreadTimelineListResponse } from "../protocol/v2/ThreadTimelineListResponse";

type FetchHistory = (params: {
  threadId: string;
  cursor?: string;
  limit: number;
}) => Promise<ThreadTimelineListResponse>;

type View = { threadId: string; loading: boolean; loadingOlder: boolean; ready: boolean };
type SavedView = { snapshot: ConversationSnapshot; position: ChatSessionScrollPosition | undefined; weight: number };

// Each visit owns its requests, including revisits to the same thread. Retired requests
// cannot publish messages, cursors, errors, or loading state into the next visit.
export class ConversationHistory {
  private view: View | null = null;
  private saved = new Map<string, SavedView>();

  constructor(
    private conversation: Conversation,
    private fetchHistory: FetchHistory,
    private ui: {
      setLoadingOlder: (loading: boolean) => void;
      setError: (message: string) => void;
      prepend: (update: () => void) => void;
      capturePosition: () => ChatSessionScrollPosition | undefined;
      showPosition: (position: ChatSessionScrollPosition | undefined) => void;
    },
  ) {}

  async show(threadId: string): Promise<void> {
    if (this.view?.ready) {
      const snapshot = this.conversation.snapshot();
      const weight = JSON.stringify({ ...snapshot, items: [...snapshot.items], live: [...snapshot.live] },
        (_key, value) => typeof value === "bigint" ? String(value) : value).length;
      if (weight <= 12 * 1024 * 1024) {
        setSessionCacheValue(this.saved, this.view.threadId, { snapshot, position: this.ui.capturePosition(), weight });
        let total = [...this.saved.values()].reduce((sum, entry) => sum + entry.weight, 0);
        while (total > 24 * 1024 * 1024) {
          const oldest = this.saved.keys().next().value;
          if (oldest === undefined) break;
          total -= this.saved.get(oldest)!.weight;
          this.saved.delete(oldest);
        }
      } else {
        this.saved.delete(this.view.threadId);
      }
    }
    const saved = getSessionCacheValue(this.saved, threadId);
    const view = { threadId, loading: true, loadingOlder: false, ready: Boolean(saved) };
    this.view = view;
    this.ui.showPosition(saved?.position);
    if (saved) {
      this.conversation.restore(saved.snapshot);
    } else {
      this.conversation.reset();
    }
    const before = this.conversation.snapshot();
    this.ui.setLoadingOlder(false);
    try {
      const page = await this.fetchHistory({ threadId, limit: 100 });
      if (this.view === view) {
        view.ready = true;
        if (saved) {
          this.conversation.refreshHistory(page.data, before);
        } else {
          this.conversation.prependHistory(page.data, page.nextCursor ?? null);
        }
      }
    } catch (error) {
      if (this.view === view) {
        this.ui.setError(`could not load the conversation: ${error instanceof Error ? error.message : String(error)}`);
      }
    } finally {
      view.loading = false;
    }
  }

  async loadOlder(): Promise<void> {
    const view = this.view;
    const cursor = this.conversation.nextCursor;
    if (!view || view.loading || view.loadingOlder || cursor === null) {
      return;
    }
    view.loadingOlder = true;
    this.ui.setLoadingOlder(true);
    try {
      const page = await this.fetchHistory({ threadId: view.threadId, cursor, limit: 100 });
      if (this.view === view) {
        this.ui.prepend(() => {
          if (this.view === view) {
            this.conversation.prependHistory(page.data, page.nextCursor ?? null);
          }
        });
      }
    } catch (error) {
      if (this.view === view) {
        this.ui.setError(`could not load earlier messages: ${error instanceof Error ? error.message : String(error)}`);
      }
    } finally {
      view.loadingOlder = false;
      if (this.view === view) {
        this.ui.setLoadingOlder(false);
      }
    }
  }
}
