import type { ServerNotification } from "../protocol/ServerNotification";
import type { ScheduledJob } from "../protocol/v2/ScheduledJob";
import type { ScheduleListParams } from "../protocol/v2/ScheduleListParams";
import type { ScheduleListResponse } from "../protocol/v2/ScheduleListResponse";

/// The most coming reminders the mailbox lists.
const MOST = 50;

export type ComingReminder = Pick<ScheduledJob, "id" | "name"> & { nextRunAt: number };

/// Reads asked for close together are one read.
const SETTLE_MS = 400;

/// The reminders JT will give, the soonest first. The backend announces no change to its schedules, so the page
/// reads them again when one may have changed: a reminder was given, or JT finished a turn or a
/// reply in which it may have set one.
export class NextReminder {
  /// Null when none is set; undefined until the first read succeeds, and while none can be read.
  next: Pick<ScheduledJob, "name" | "nextRunAt"> | null | undefined;
  /// Every one set, for the mailbox; none while none can be read.
  coming: readonly ComingReminder[] = [];
  private timer: number | undefined;
  private reading = 0;

  constructor(
    private readonly list: (params: ScheduleListParams) => Promise<ScheduleListResponse>,
    private readonly changed: () => void,
  ) {}

  async load(): Promise<void> {
    const reading = ++this.reading;
    let coming: ComingReminder[] = [];
    let next: ComingReminder | null | undefined;
    try {
      coming = await this.read();
      next = coming[0] ?? null;
    } catch {
      // The card leaves the line out rather than showing a reminder that may be gone.
      next = undefined;
    }
    if (reading !== this.reading) return;
    this.next = next;
    this.coming = coming;
    this.changed();
  }

  apply(notification: ServerNotification): void {
    const mayHaveChanged =
      (notification.method === "notice/updated" && notification.params.notice.kind === "reminder") ||
      notification.method === "turn/completed" ||
      (notification.method === "thread/voice/event" && notification.params.type === "replyDone");
    if (!mayHaveChanged) return;
    window.clearTimeout(this.timer);
    this.timer = window.setTimeout(() => void this.load(), SETTLE_MS);
  }

  /// The list comes soonest first, with what will not run again last.
  private async read(): Promise<ComingReminder[]> {
    const coming: ComingReminder[] = [];
    let cursor: string | null = null;
    do {
      const page: ScheduleListResponse = await this.list({ cursor });
      for (const { id, name, kind, enabled, nextRunAt } of page.data) {
        if (kind === "reminder" && enabled && nextRunAt !== null) coming.push({ id, name, nextRunAt });
      }
      cursor = page.nextCursor;
    } while (cursor && coming.length < MOST);
    return coming.slice(0, MOST);
  }
}
