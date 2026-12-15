import type { ServerNotification } from "../protocol/ServerNotification";
import type { ThreadItem } from "../protocol/v2/ThreadItem";
import type { ThreadVoiceItem } from "../protocol/v2/ThreadVoiceItem";
import type { ThreadTimelineEntry } from "../protocol/v2/ThreadTimelineEntry";

export type Row =
  | {
      kind: "said";
      id: string;
      role: "user" | "assistant";
      text: string;
      time: number;
      live: boolean;
    }
  | { kind: "item"; id: string; item: ThreadItem; time: number; live?: boolean };

export type ConversationSnapshot = {
  records: ThreadVoiceItem[];
  items: Map<string, ThreadItem>;
  live: Set<string>;
  nextCursor: string | null;
};

// The Voice view shows Realtime records, and an item only where a promotion points at it.
export class Conversation {
  private records: ThreadVoiceItem[] = [];
  private items = new Map<string, ThreadItem>();
  private live = new Set<string>();
  /// Started calls in the current stream, by turn; history alone cannot prove they still run.
  private liveItems = new Map<string, string>();
  /// Cursor for the page before the oldest one loaded; null when history is complete.
  nextCursor: string | null = null;

  constructor(private onChange: () => void) {}

  snapshot(): ConversationSnapshot {
    return { records: [...this.records], items: new Map(this.items), live: new Set(this.live), nextCursor: this.nextCursor };
  }

  restore(snapshot: ConversationSnapshot): void {
    this.records = [...snapshot.records];
    this.items = new Map(snapshot.items);
    this.live = new Set(snapshot.live);
    this.liveItems.clear();
    this.nextCursor = snapshot.nextCursor;
    this.onChange();
  }

  refreshHistory(entries: ThreadTimelineEntry[], before: ConversationSnapshot): void {
    const previous = new Map(before.records.map((record) => [record.id, record]));
    const changed = this.records.filter((record) => previous.get(record.id) !== record);
    const changedItems = [...this.items].filter(([id, item]) => before.items.get(id) !== item);
    this.absorb(entries);
    for (const record of changed) this.upsert(record);
    for (const [id, item] of changedItems) this.items.set(id, item);
    this.onChange();
  }

  reset(): void {
    this.records = [];
    this.items.clear();
    this.live.clear();
    this.liveItems.clear();
    this.nextCursor = null;
    this.onChange();
  }

  /// History fills gaps; records already received live or on a newer page take precedence.
  prependHistory(entries: ThreadTimelineEntry[], nextCursor: string | null): void {
    const newer = this.records;
    const newerItems = new Map(this.items);
    this.records = [];
    this.absorb(entries);
    for (const record of newer) {
      this.upsert(record);
    }
    for (const [id, item] of newerItems) {
      this.items.set(id, item);
    }
    this.nextCursor = nextCursor;
    this.onChange();
  }

  private absorb(entries: ThreadTimelineEntry[]): void {
    for (const entry of entries) {
      if (entry.type === "realtime") {
        this.upsert(entry.item);
      } else if (entry.type === "item") {
        this.items.set(entry.item.id, entry.item);
      }
    }
  }

  apply(notification: ServerNotification): void {
    switch (notification.method) {
      case "thread/voice/item/started":
        this.upsert(notification.params.item);
        this.live.add(notification.params.item.id);
        break;
      case "thread/voice/item/completed":
        this.upsert(notification.params.item);
        this.live.delete(notification.params.item.id);
        break;
      case "thread/voice/item/transcript/delta": {
        const record = this.records.find(
          (record) => record.id === notification.params.itemId,
        );
        if (record?.type === "transcriptSegment") {
          this.upsert({ ...record, text: record.text + notification.params.delta });
        }
        break;
      }
      case "item/started":
        this.liveItems.set(notification.params.item.id, notification.params.turnId);
        this.items.set(notification.params.item.id, notification.params.item);
        break;
      case "item/completed":
        this.liveItems.delete(notification.params.item.id);
        this.items.set(notification.params.item.id, notification.params.item);
        break;
      case "turn/completed":
        for (const [id, turnId] of this.liveItems) {
          if (turnId === notification.params.turn.id) this.liveItems.delete(id);
        }
        break;
      default:
        return;
    }
    this.onChange();
  }

  rows(): Row[] {
    const rows: Row[] = [];
    for (const record of this.records) {
      const time = Number(record.createdAtMs);
      switch (record.type) {
        case "transcriptSegment":
          // A line takes its place before its words arrive.
          if (record.text === "") {
            break;
          }
          rows.push({
            kind: "said",
            id: record.id,
            role: record.role,
            text: record.text,
            time,
            live: this.live.has(record.id),
          });
          break;
        case "bemItemPromoted": {
          const item = this.items.get(record.itemId);
          if (item) {
            rows.push({ kind: "item", id: record.id, item, time, ...(this.liveItems.has(item.id) ? { live: true } : {}) });
          }
          break;
        }
      }
    }
    return rows;
  }

  // Records are kept in the order they were made, not the order they arrive: a spoken
  // line's transcript can land after the reply to it has begun.
  private upsert(record: ThreadVoiceItem): void {
    const index = this.records.findIndex(
      (existing) => existing.id === record.id,
    );
    if (index !== -1) {
      this.records[index] = record;
      return;
    }
    const time = Number(record.createdAtMs);
    let at = this.records.length;
    while (at > 0 && Number(this.records[at - 1].createdAtMs) > time) {
      at -= 1;
    }
    this.records.splice(at, 0, record);
  }
}
