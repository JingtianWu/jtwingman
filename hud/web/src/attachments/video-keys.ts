// A video's keys while the viewer shows it: Space and K play or pause, ← and → seek 10 seconds,
// ↑ and ↓ change the volume, M mutes, 0–9 jump to that tenth, L loops. The system web view's own
// controls take Space only in full screen, so the viewer handles every key itself.

const SEEK_SECONDS = 10;
const VOLUME_STEP = 0.1;
const DEFAULT_VOLUME = 1;
const EDITABLE = "input, textarea, select, [contenteditable]";
const HANDLED = [
  " ",
  "ArrowLeft",
  "ArrowUp",
  "ArrowRight",
  "ArrowDown",
  "0",
  "1",
  "2",
  "3",
  "4",
  "5",
  "6",
  "7",
  "8",
  "9",
  "k",
  "l",
  "m",
];

export class VideoKeys {
  private lastKey: string | null = null;
  /** The last audible volume, restored when unmuting a video silenced by its volume. */
  private lastVolume = 0;
  private requestedVolume = DEFAULT_VOLUME;

  constructor(private readonly video: () => HTMLVideoElement | undefined) {}

  /** For keydown and keyup on the element around the video. */
  handle(event: KeyboardEvent): void {
    const media = this.video();
    if (!media) {
      return;
    }
    const { key, type, altKey, ctrlKey, metaKey, shiftKey } = event;
    const pressed = type === "keydown";
    const repeat = pressed && key === this.lastKey;
    if (altKey || ctrlKey || metaKey || shiftKey) {
      return;
    }
    if (!key) {
      return;
    }
    if (!pressed) {
      this.lastKey = null;
      return;
    }
    const focused = document.activeElement;
    if (focused instanceof Element) {
      if (focused.matches(EDITABLE)) {
        return;
      }
      if (key === " " && focused.matches('button, [role^="menuitem"]')) {
        return;
      }
    }
    if (HANDLED.includes(key)) {
      event.preventDefault();
      event.stopPropagation();
    }
    switch (key) {
      case "0":
      case "1":
      case "2":
      case "3":
      case "4":
      case "5":
      case "6":
      case "7":
      case "8":
      case "9":
        if (!repeat) {
          seek(media, (duration(media) / 10) * Number.parseInt(key, 10));
        }
        break;
      case " ":
      case "k":
        if (!repeat) {
          togglePlay(media);
        }
        break;
      case "ArrowUp":
        this.increaseVolume(media, VOLUME_STEP);
        break;
      case "ArrowDown":
        this.increaseVolume(media, -VOLUME_STEP);
        break;
      case "m":
        if (!repeat) {
          this.toggleMuted(media);
        }
        break;
      case "ArrowRight":
        seek(media, media.currentTime + SEEK_SECONDS);
        break;
      case "ArrowLeft":
        seek(media, media.currentTime - SEEK_SECONDS);
        break;
      case "l":
        media.loop = !media.loop;
        break;
      default:
        break;
    }
    this.lastKey = key;
  }

  private setVolume(media: HTMLVideoElement, value: number) {
    const volume = Math.min(Math.max(value, 0), 1);
    // Decreases are ignored, so ramping down to zero does not leave a near-silent volume behind.
    if (volume > 0 && (!this.lastVolume || volume >= this.requestedVolume)) {
      this.lastVolume = volume;
    }
    this.requestedVolume = volume;
    media.volume = volume;
    if (media.muted && volume > 0) {
      media.muted = false;
    }
  }

  private increaseVolume(media: HTMLVideoElement, step: number) {
    this.setVolume(media, (media.muted ? 0 : media.volume) + step);
  }

  /** A volume of zero counts as muted, so the toggle always has an audible effect. */
  private toggleMuted(media: HTMLVideoElement) {
    const muted = !(media.muted || media.volume === 0);
    if (!muted && media.volume === 0) {
      this.setVolume(media, this.lastVolume > 0 ? this.lastVolume : DEFAULT_VOLUME);
    }
    media.muted = muted;
  }
}

/** Zero until the duration is known. */
function duration(media: HTMLVideoElement): number {
  const value = media.duration;
  return Number.isFinite(value) ? value : 0;
}

function seek(media: HTMLVideoElement, time: number) {
  const length = duration(media);
  if (!length) {
    return;
  }
  media.currentTime = time > 0 ? Math.min(time, length) : 0;
}

function togglePlay(media: HTMLVideoElement) {
  if (!media.paused && !media.ended) {
    media.pause();
    return;
  }
  void media.play().catch(() => {});
}
