import type { ComposerAttachment } from "./attachment-types.ts";
import { generateAttachmentId } from "./attachment-payload-store.ts";

export type AttachmentRead = {
  attachment: ComposerAttachment;
  state: "reading" | "ready" | "error";
  progress?: number;
  cancel?: () => void;
};

/** The reads of one draft's files, kept in the order they were added. */
export class AttachmentReadLifecycle {
  pendingReads = 0;
  private controller = new AbortController();
  private entries: AttachmentRead[] = [];

  constructor(private readonly notify: () => void) {}

  get readSignal(): AbortSignal {
    return this.controller.signal;
  }

  updatePending(readSignal: AbortSignal, delta: 1 | -1): void {
    if (this.controller.signal !== readSignal) {
      return;
    }
    this.pendingReads = Math.max(0, this.pendingReads + delta);
    this.notify();
  }

  begin(files: readonly File[], attachments: ComposerAttachment[]): AttachmentRead[] {
    this.project(attachments);
    const entries = files.map((file): AttachmentRead => ({
      attachment: {
        id: generateAttachmentId(),
        origin: "file",
        mimeType: file.type || "application/octet-stream",
        fileName: file.name,
        sizeBytes: file.size,
      },
      state: "reading",
    }));
    this.entries.push(...entries);
    this.notify();
    return entries;
  }

  // Ready payloads remain owned by the draft. Reconcile their membership while retaining unread
  // slots in admission order across overlapping batches.
  project(attachments: readonly ComposerAttachment[]): readonly AttachmentRead[] {
    const current = new Map(attachments.map((attachment) => [attachment.id, attachment]));
    this.entries = this.entries.filter((entry) => {
      const attachment = current.get(entry.attachment.id);
      if (attachment) {
        entry.attachment = attachment;
        current.delete(attachment.id);
      }
      return entry.state !== "ready" || attachment !== undefined;
    });
    for (const attachment of current.values()) {
      this.entries.push({ attachment, state: "ready" });
    }
    return this.entries;
  }

  complete(entry: AttachmentRead): void {
    if (!this.entries.includes(entry)) {
      return;
    }
    entry.state = "ready";
    entry.cancel = undefined;
    this.notify();
  }

  fail(entry: AttachmentRead): void {
    if (!this.entries.includes(entry)) {
      return;
    }
    entry.state = "error";
    entry.cancel = undefined;
    this.notify();
  }

  updateProgress(entry: AttachmentRead, fraction: number): void {
    if (!this.entries.includes(entry) || entry.state !== "reading") {
      return;
    }
    entry.progress = fraction;
    this.notify();
  }

  remove(entry: AttachmentRead): void {
    this.entries = this.entries.filter((candidate) => candidate !== entry);
    entry.cancel?.();
    entry.cancel = undefined;
    this.notify();
  }

  abortReads(): void {
    const controller = this.controller;
    this.controller = new AbortController();
    this.entries = [];
    this.pendingReads = 0;
    controller.abort();
    this.notify();
  }
}
