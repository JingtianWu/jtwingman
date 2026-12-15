import type { ServerNotification } from "../protocol/ServerNotification";
import type { Pause } from "../protocol/v2/Pause";
import type { PauseReadResponse } from "../protocol/v2/PauseReadResponse";
import type { PauseSetParams } from "../protocol/v2/PauseSetParams";
import type { PauseSetResponse } from "../protocol/v2/PauseSetResponse";

/// "Pause everything" or "Resume everything" was clicked. The detail is whether everything is to
/// be paused.
export const PAUSE_EVERYTHING = "pause-everything";

/// Asks for everything to be paused, or resumed, from an element in the page.
export function pauseEverything(from: EventTarget, paused: boolean): void {
  from.dispatchEvent(new CustomEvent(PAUSE_EVERYTHING, { detail: paused, bubbles: true, composed: true }));
}

/// The line under Ongoing tasks while everything is paused: since when, with the day when it was
/// not today. A pause whose time JT cannot read says only that it is paused.
export function pausedSince(pause: Pause, now: Date = new Date()): string {
  if (pause.pausedAt === null) return "Paused";
  const since = new Date(pause.pausedAt * 1000);
  const today = since.toDateString() === now.toDateString();
  const time = since.toLocaleString([], {
    ...(today ? {} : { month: "short", day: "numeric" }),
    hour: "numeric",
    minute: "2-digit",
  });
  return `Paused since ${time}`;
}

/// The switch that pauses everything, as the backend keeps it: read at start, kept current by
/// `pause/changed`, which every client hears however the pause was made.
export class PauseSwitch {
  /// The pause, or null while everything runs.
  pause: Pause | null = null;
  /// A pause or resume this page asked for and the backend has not answered yet.
  setting = false;
  /// Whether a change arrived while the state was being read; it is newer than the read.
  private changedWhileLoading = false;

  constructor(
    private readonly read: () => Promise<PauseReadResponse>,
    private readonly set: (params: PauseSetParams) => Promise<PauseSetResponse>,
    private readonly changed: () => void,
  ) {}

  async load(): Promise<void> {
    this.changedWhileLoading = false;
    const { pause } = await this.read();
    if (this.changedWhileLoading) return;
    this.pause = pause ?? null;
    this.changed();
  }

  apply(notification: ServerNotification): void {
    if (notification.method !== "pause/changed") return;
    this.changedWhileLoading = true;
    this.pause = notification.params.pause;
    this.changed();
  }

  /// Pauses everything, or resumes what the pause paused.
  async toggle(paused: boolean): Promise<void> {
    if (this.setting) return;
    this.setting = true;
    this.changed();
    try {
      const { pause } = await this.set({ paused });
      this.changedWhileLoading = true;
      this.pause = pause;
    } finally {
      this.setting = false;
      this.changed();
    }
  }
}
