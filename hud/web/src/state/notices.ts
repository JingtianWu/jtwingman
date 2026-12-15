import type { ServerNotification } from "../protocol/ServerNotification";
import type { Notice } from "../protocol/v2/Notice";
import type { NoticeDismissParams } from "../protocol/v2/NoticeDismissParams";
import type { NoticeDismissResponse } from "../protocol/v2/NoticeDismissResponse";
import type { NoticeListParams } from "../protocol/v2/NoticeListParams";
import type { NoticeListResponse } from "../protocol/v2/NoticeListResponse";

declare global {
  interface Window {
    /// What a click on one of JT.app's notifications asks of the page, once the shell has opened
    /// the HUD: open the item, or the inbox when JT.app no longer knows the item.
    hudNotices: { open(id: string, conversationId: string | null): void; openInbox(): void };
  }
}

/// Whether JT.app may post notifications, as the shell reports it.
export type NotificationPermission = "granted" | "denied" | "notDetermined";

/// JT.app's notifications. The shell posts one per item and knows nothing of the rule.
export type NotificationShell = {
  post(notice: Notice): void;
  remove(id: string): void;
  /// Null when JT.app cannot post at all, as in a development run.
  permission(): Promise<NotificationPermission | null>;
};

/// What the page asks of the shell's `notification` handler, and how it answers.
type ShellMessage =
  | { type: "status" }
  | { type: "post"; id: string; title: string; body: string; conversationId: string | null }
  | { type: "remove"; id: string };
type ShellReply = { ok?: boolean; permission?: unknown };
type ShellHandler = { postMessage(message: ShellMessage): Promise<unknown> };

/// The shell's `notification` handler, or null when the page runs without JT.app's shell.
export function notificationShell(): NotificationShell | null {
  const handler = (window.webkit?.messageHandlers as { notification?: ShellHandler } | undefined)?.notification;
  if (!handler) return null;
  const send = (message: ShellMessage) => handler.postMessage(message).catch(() => undefined);
  return {
    post: (notice) => void send({
      type: "post", id: notice.id, title: notice.title, body: notice.body, conversationId: notice.threadId,
    }),
    remove: (id) => void send({ type: "remove", id }),
    permission: async () => {
      const reply = (await send({ type: "status" })) as ShellReply | undefined;
      const permission = reply?.ok ? reply.permission : undefined;
      return permission === "granted" || permission === "denied" || permission === "notDetermined" ? permission : null;
    },
  };
}

/// Read, heard or resolved: the item needs no notification.
export function dealtWith(notice: Notice): boolean {
  return notice.read || notice.resolved || notice.delivery === "heard";
}

/// Waiting work not yet answered or withdrawn: it stays in the inbox until it is, and cannot be
/// dismissed.
export function waits(notice: Notice): boolean {
  return notice.kind === "waiting" && !notice.resolved;
}

/// The most ids one `notice/dismiss` takes.
const DISMISS_LIMIT = 100;
/// How long a removed item can be brought back.
const UNDO_MS = 6000;

/// JT's inbox as the backend keeps it: listed at start, kept current by `notice/updated` and
/// `notice/removed`. An item that turns unheard while the user is not viewing its conversation gets
/// a notification from JT.app, removed once the item is read, heard, resolved or removed. A list
/// read at start posts nothing: what waited while JT.app was closed is shown in the inbox, not
/// announced.
export class Notices {
  private items = new Map<string, Notice>();
  /// Ids changed or removed while the list loads; their state is newer than the page.
  private changedWhileLoading: Set<string> | null = null;
  /// Items whose dismissal is in flight.
  private dismissingIds = new Set<string>();
  /// Items taken off the list and not dismissed yet.
  private held = new Set<string>();
  private holdTimer: ReturnType<typeof setTimeout> | undefined;
  /// Null until the shell answers, and when JT.app cannot post.
  permission: NotificationPermission | null = null;

  constructor(
    private readonly list: (params: NoticeListParams) => Promise<NoticeListResponse>,
    private readonly dismissRequest: (params: NoticeDismissParams) => Promise<NoticeDismissResponse>,
    private readonly shell: NotificationShell | null,
    /// Whether the user is looking at this conversation now.
    private readonly viewing: (threadId: string) => boolean,
    private readonly changed: () => void,
    /// A held removal the backend refused; its items are listed again.
    private readonly failed: (error: unknown) => void = () => {},
  ) {}

  async load(): Promise<void> {
    const changedWhileLoading = new Set<string>();
    this.changedWhileLoading = changedWhileLoading;
    try {
      const found = new Map<string, Notice>();
      let cursor: string | null = null;
      do {
        const page: NoticeListResponse = await this.list({ cursor });
        for (const notice of page.data) found.set(notice.id, notice);
        cursor = page.nextCursor;
      } while (cursor);
      for (const id of changedWhileLoading) {
        const notice = this.items.get(id);
        if (notice) {
          found.set(id, notice);
        } else {
          found.delete(id);
        }
      }
      this.items = found;
      // A notification posted before the page reloaded may be for an item read, heard or
      // resolved meanwhile; the shell ignores an item it has none for.
      for (const notice of found.values()) {
        if (dealtWith(notice)) this.shell?.remove(notice.id);
      }
      this.changed();
    } finally {
      if (this.changedWhileLoading === changedWhileLoading) this.changedWhileLoading = null;
    }
  }

  apply(notification: ServerNotification): void {
    if (notification.method === "notice/updated") this.update(notification.params.notice);
    if (notification.method === "notice/removed") this.remove(notification.params.ids);
  }

  /// Items that left the inbox, dismissed here or elsewhere or aged out, with their notifications.
  private remove(ids: readonly string[]): void {
    if (ids.length === 0) return;
    for (const id of ids) {
      this.changedWhileLoading?.add(id);
      this.items.delete(id);
      this.held.delete(id);
      // Also one posted before the page reloaded; the shell ignores an item it has none for.
      this.shell?.remove(id);
    }
    this.changed();
  }

  /// Dismisses items, except waiting work not yet answered and what is already being dismissed;
  /// each leaves the list once the backend has removed it.
  async dismiss(...ids: string[]): Promise<void> {
    const going = this.dismissable(ids).filter((id) => !this.dismissingIds.has(id));
    if (going.length === 0) return;
    for (const id of going) this.dismissingIds.add(id);
    this.changed();
    try {
      for (let at = 0; at < going.length; at += DISMISS_LIMIT) {
        const { dismissed } = await this.dismissRequest({ ids: going.slice(at, at + DISMISS_LIMIT) });
        this.remove(dismissed);
      }
    } finally {
      for (const id of going) this.dismissingIds.delete(id);
      this.changed();
    }
  }

  private dismissable(ids: readonly string[]): string[] {
    return ids.filter((id) => {
      const notice = this.items.get(id);
      return notice !== undefined && !waits(notice);
    });
  }

  /// Takes items off the list and dismisses them a little later, so that until then nothing is
  /// deleted and Undo only has to let them go. Items taken off before go now.
  removeSoon(ids: readonly string[]): void {
    this.removeHeld();
    const held = this.dismissable(ids);
    if (held.length === 0) return;
    this.held = new Set(held);
    this.holdTimer = setTimeout(() => this.removeHeld(), UNDO_MS);
    this.changed();
  }

  /// Undo: the held items are back, as they were.
  keepHeld(): void {
    clearTimeout(this.holdTimer);
    if (this.held.size === 0) return;
    this.held = new Set();
    this.changed();
  }

  /// Dismisses the held items now: their time is over, or the user can no longer undo.
  removeHeld(): void {
    const ids = [...this.held];
    this.keepHeld();
    if (ids.length > 0) void this.dismiss(...ids).catch(this.failed);
  }

  /// Whether Undo can still bring back what was taken off.
  holding(): boolean {
    return this.held.size > 0;
  }

  /// A notice the backend answered with, such as after `notice/read`.
  update(notice: Notice): void {
    const before = this.items.get(notice.id);
    this.changedWhileLoading?.add(notice.id);
    this.items.set(notice.id, notice);
    // Newer news than what the user took off: it is not removed unseen.
    if (before && notice.updatedAt > before.updatedAt) this.held.delete(notice.id);
    if (dealtWith(notice)) {
      // Also one posted before the page reloaded; the shell ignores an item it has none for.
      if (!before || !dealtWith(before)) this.shell?.remove(notice.id);
    } else if (
      notice.delivery === "unheard" && before?.delivery !== "unheard" &&
      !(notice.threadId !== null && this.viewing(notice.threadId))
    ) {
      this.shell?.post(notice);
    }
    this.changed();
  }

  /// Asks the shell again: the user may have changed it in System Settings meanwhile.
  async refreshPermission(): Promise<void> {
    if (!this.shell) return;
    const permission = await this.shell.permission();
    if (permission === this.permission) return;
    this.permission = permission;
    this.changed();
  }

  get(id: string): Notice | undefined {
    return this.items.get(id);
  }

  /// Every item listed, the most recently changed first; what was just taken off and what is being
  /// dismissed are not.
  all(): Notice[] {
    return [...this.items.values()]
      .filter((notice) => !this.held.has(notice.id) && !this.dismissingIds.has(notice.id))
      .sort((a, b) => b.updatedAt - a.updatedAt || (a.id < b.id ? -1 : 1));
  }
}
