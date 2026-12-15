import { getAttachmentPreviewUrl, releaseAttachmentPayloads } from "../attachments/attachment-payload-store.ts";
import { isImageAttachment, type ComposerAttachment } from "../attachments/attachment-types.ts";

export type LocalImage = { src: string; name: string };

/** A message shown at send, until its record replaces it. */
export type PendingMessage = {
  clientId: string;
  threadId: string;
  text: string;
  attachments: readonly ComposerAttachment[];
  time: number;
  /** Sending: waiting for the record. Not sent: its voice session ended first. */
  state: "sending" | "recorded" | "notSent";
  /** The backend took the request; only the record or the session's end settles it now. */
  accepted: boolean;
  /** Its voice session ended while the request was out: once taken, it is not recorded. */
  sessionEnded: boolean;
  /** Sent again from "Not sent": the composer no longer holds it. */
  retried?: boolean;
  /** A click in JT's drawing wrote it, so it never answers what waits for the user. */
  clicked?: boolean;
};

/**
 * Each conversation's messages sent and not yet recorded. A record carrying a message's id
 * replaces it; one that never comes, because its voice session ended first, leaves it marked
 * "Not sent". A message sent while its conversation's voice rests waits here until voice is
 * connected again. The pictures of a recorded message stay in the page while its conversation is
 * shown, so they do not flash as the stored copies load.
 */
export class PendingMessages {
  private messages: PendingMessage[] = [];
  /** Recorded messages' attachments, kept for their pictures. */
  private kept = new Map<string, PendingMessage>();
  /** Messages waiting for voice, not yet sent to the backend: told whether voice came back for them. */
  private held = new Map<string, (connected: boolean) => void>();

  constructor(private onChange: () => void) {}

  add(message: Omit<PendingMessage, "state" | "accepted" | "sessionEnded">): void {
    this.messages = [...this.messages, { ...message, state: "sending", accepted: false, sessionEnded: false }];
    this.onChange();
  }

  private update(clientId: string, change: (message: PendingMessage) => PendingMessage | null): void {
    let changed = false;
    this.messages = this.messages.flatMap((message) => {
      if (message.clientId !== clientId) {
        return [message];
      }
      changed = true;
      const next = change(message);
      return next ? [next] : [];
    });
    if (changed) {
      this.onChange();
    }
  }

  accepted(clientId: string): void {
    this.update(clientId, (message) => ({
      ...message,
      accepted: true,
      state: message.state === "sending" && message.sessionEnded ? "notSent" : message.state,
    }));
  }

  /** The backend refused it: a first send goes back to the composer, a retry stays "Not sent". */
  refused(clientId: string): void {
    this.update(clientId, (message) => (message.retried ? { ...message, state: "notSent" } : null));
  }

  /** Its record exists; it shows until the chat has the record's row. */
  recorded(clientId: string): void {
    this.update(clientId, (message) => ({ ...message, state: "recorded" }));
  }

  /** The chat shows these records now: their messages are done. */
  shown(clientIds: ReadonlySet<string>): void {
    const done = this.messages.filter((message) => clientIds.has(message.clientId));
    if (done.length === 0) {
      return;
    }
    for (const message of done) {
      this.kept.set(message.clientId, message);
    }
    this.messages = this.messages.filter((message) => !clientIds.has(message.clientId));
    this.onChange();
  }

  /**
   * Its conversation's voice rests: the message waits to be sent until voice is connected. True
   * then; false if its voice session ends first, which leaves it "Not sent".
   */
  hold(clientId: string): Promise<boolean> {
    if (!this.messages.some((message) => message.clientId === clientId && message.state === "sending")) {
      return Promise.resolve(false);
    }
    return new Promise((resolve) => this.held.set(clientId, resolve));
  }

  /** Voice is connected for the conversation: its waiting messages go now, in the order sent. */
  voiceConnected(threadId: string): void {
    for (const message of this.messages) {
      if (message.threadId === threadId) this.settle(message.clientId, true);
    }
  }

  private settle(clientId: string, connected: boolean): void {
    const resolve = this.held.get(clientId);
    if (!resolve) return;
    this.held.delete(clientId);
    resolve(connected);
  }

  /** A voice session ended: what it took and did not record never will be, and what waited for it is not sent. */
  sessionEnded(threadId: string): void {
    let changed = false;
    const unsent: string[] = [];
    this.messages = this.messages.map((message) => {
      if (message.threadId !== threadId || message.state !== "sending") {
        return message;
      }
      changed = true;
      if (this.held.has(message.clientId)) {
        unsent.push(message.clientId);
        return { ...message, state: "notSent" };
      }
      return message.accepted ? { ...message, state: "notSent" } : { ...message, sessionEnded: true };
    });
    for (const clientId of unsent) this.settle(clientId, false);
    if (changed) {
      this.onChange();
    }
  }

  /** Sends a message that was not sent again, under a new id. */
  retry(clientId: string, newClientId: string): PendingMessage | null {
    const message = this.messages.find((candidate) => candidate.clientId === clientId);
    if (!message || message.state !== "notSent") {
      return null;
    }
    const retried: PendingMessage = {
      ...message,
      clientId: newClientId,
      state: "sending",
      accepted: false,
      sessionEnded: false,
      retried: true,
    };
    this.messages = this.messages.map((candidate) => (candidate === message ? retried : candidate));
    this.onChange();
    return retried;
  }

  forThread(threadId: string): PendingMessage[] {
    return this.messages.filter((message) => message.threadId === threadId);
  }

  sending(threadId: string): boolean {
    return this.messages.some((message) => message.threadId === threadId && message.state === "sending");
  }

  /** The page's own pictures of a recorded message, in its order, under the names they were sent with. */
  localImages(clientId: string): LocalImage[] | undefined {
    const message = this.kept.get(clientId);
    if (!message) {
      return undefined;
    }
    return message.attachments
      .filter((attachment) => attachment.origin !== "paste" && isImageAttachment(attachment))
      .flatMap((attachment) => {
        const src = getAttachmentPreviewUrl(attachment);
        return src ? [{ src, name: attachment.fileName }] : [];
      });
  }

  /** Another conversation is shown: the records' stored copies serve from now on. */
  releaseKept(exceptThreadId: string): void {
    for (const [clientId, message] of this.kept) {
      if (message.threadId !== exceptThreadId) {
        releaseAttachmentPayloads(message.attachments);
        this.kept.delete(clientId);
      }
    }
  }
}
