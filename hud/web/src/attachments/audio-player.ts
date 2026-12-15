// An audio file's player: play and pause, the time, a seek bar and mute. Space plays or pauses and
// the arrow keys seek while the player has focus. One recording plays at a time.
import { html, LitElement } from "lit";
import { customElement, property, state } from "lit/decorators.js";
import { ref } from "lit/directives/ref.js";
import { styleMap } from "lit/directives/style-map.js";
import { icons } from "../lib/icons.ts";

const SEEK_STEP_SECONDS = 5;

type ActiveAudio = { media: HTMLMediaElement; onSuperseded: () => void };
let activeAudio: ActiveAudio | null = null;

/** Claims the page's audio slot and pauses any other recording playing. */
function claimAudioPlayback(media: HTMLMediaElement, onSuperseded: () => void): void {
  if (activeAudio?.media === media) {
    activeAudio.onSuperseded = onSuperseded;
    return;
  }
  activeAudio?.onSuperseded();
  activeAudio?.media.pause();
  activeAudio = { media, onSuperseded };
}

function releaseAudioPlayback(media: HTMLMediaElement): void {
  if (activeAudio?.media === media) {
    activeAudio = null;
  }
}

function formatMediaTime(seconds: number): string {
  if (!Number.isFinite(seconds) || seconds < 0) {
    return "0:00";
  }
  const wholeSeconds = Math.floor(seconds);
  const minutes = Math.floor(wholeSeconds / 60);
  const remainder = wholeSeconds % 60;
  return `${minutes}:${String(remainder).padStart(2, "0")}`;
}

@customElement("jt-audio-player")
export class JtAudioPlayer extends LitElement {
  @property() src = "";
  @property() label = "";
  /** The file cannot be played here. */
  @property({ attribute: false }) onUnavailable?: () => void;

  @state() private currentTime = 0;
  @state() private duration = 0;
  @state() private buffered = 0;
  @state() private playing = false;
  @state() private muted = false;

  private media: HTMLAudioElement | null = null;
  private playRequest: Promise<void> | null = null;

  createRenderRoot() {
    return this;
  }

  override disconnectedCallback(): void {
    if (this.media) {
      if (!this.media.paused) {
        this.media.pause();
      }
      releaseAudioPlayback(this.media);
    }
    super.disconnectedCallback();
  }

  private setMedia = (element: Element | undefined) => {
    this.media = element instanceof HTMLAudioElement ? element : null;
    if (this.media) {
      this.media.muted = this.muted;
    }
  };

  private togglePlayback(): void {
    const media = this.media;
    if (!media) {
      return;
    }
    if (media.paused) {
      claimAudioPlayback(media, () => undefined);
      const playback = media.play();
      if (!this.playRequest) {
        // Play in the click's task so the user's gesture still counts.
        this.playRequest = playback
          .catch(() => {
            releaseAudioPlayback(media);
            this.playing = false;
          })
          .finally(() => {
            this.playRequest = null;
          });
      } else {
        void playback.catch(() => {
          releaseAudioPlayback(media);
          this.playing = false;
        });
      }
    } else {
      media.pause();
    }
  }

  private seekTo(nextTime: number): void {
    const media = this.media;
    if (!media || !Number.isFinite(nextTime)) {
      return;
    }
    media.currentTime = Math.max(0, Math.min(nextTime, this.duration || nextTime));
    this.currentTime = media.currentTime;
  }

  private toggleMuted(): void {
    this.muted = !this.muted;
    if (this.media) {
      this.media.muted = this.muted;
    }
  }

  private handlePlayerKeydown(event: KeyboardEvent): void {
    const seekTarget = event.target instanceof HTMLInputElement && event.target.type === "range";
    if (event.target !== event.currentTarget && !seekTarget) {
      return;
    }
    if (!seekTarget && event.key === " ") {
      event.preventDefault();
      this.togglePlayback();
      return;
    }
    if (
      event.key === "ArrowLeft" ||
      event.key === "ArrowRight" ||
      (seekTarget && (event.key === "ArrowDown" || event.key === "ArrowUp"))
    ) {
      event.preventDefault();
      const direction = event.key === "ArrowLeft" || event.key === "ArrowDown" ? -1 : 1;
      this.seekTo(this.currentTime + direction * SEEK_STEP_SECONDS);
    }
  }

  private updateBuffered(): void {
    const media = this.media;
    if (!media || !this.duration || media.buffered.length === 0) {
      this.buffered = 0;
      return;
    }
    this.buffered = Math.min(1, media.buffered.end(media.buffered.length - 1) / this.duration);
  }

  override render() {
    const progress = this.duration > 0 ? Math.min(1, this.currentTime / this.duration) : 0;
    const timeLabel = `${formatMediaTime(this.currentTime)} / ${formatMediaTime(this.duration)}`;
    return html`
      <div
        class="chat-audio-player"
        role="group"
        aria-label=${this.label}
        tabindex="0"
        @keydown=${(event: KeyboardEvent) => this.handlePlayerKeydown(event)}
      >
        <button
          type="button"
          class="chat-audio-player__toggle"
          aria-label=${this.playing ? "Pause" : "Play"}
          @click=${() => this.togglePlayback()}
        >
          ${this.playing ? icons.pause : icons.play}
        </button>
        <div class="chat-audio-player__time" aria-live="off"><span>${timeLabel}</span></div>
        <div class="chat-audio-player__timeline">
          <input
            class="chat-audio-player__seek"
            type="range"
            min="0"
            max=${String(this.duration || 0)}
            step="0.01"
            .value=${String(Math.min(this.currentTime, this.duration || this.currentTime))}
            aria-label="Seek"
            aria-valuetext=${timeLabel}
            style=${styleMap({
              "--chat-audio-progress": `${progress * 100}%`,
              "--chat-audio-buffered": `${Math.max(progress, this.buffered) * 100}%`,
            })}
            @input=${(event: Event) => this.seekTo(Number((event.currentTarget as HTMLInputElement).value))}
          />
        </div>
        <button
          type="button"
          class="chat-audio-player__volume"
          aria-label=${this.muted ? "Unmute" : "Mute"}
          @click=${() => this.toggleMuted()}
        >
          ${this.muted ? icons.volumeX : icons.volume2}
        </button>
      </div>
      <audio
        class="chat-audio-player__media"
        preload="metadata"
        src=${this.src}
        aria-label=${this.label}
        ${ref(this.setMedia)}
        @loadedmetadata=${() => {
          if (!this.media) {
            return;
          }
          this.duration = Number.isFinite(this.media.duration) ? this.media.duration : 0;
          this.currentTime = this.media.currentTime;
          this.updateBuffered();
        }}
        @durationchange=${() => {
          if (this.media) {
            this.duration = Number.isFinite(this.media.duration) ? this.media.duration : 0;
          }
        }}
        @timeupdate=${() => {
          if (this.media) {
            this.currentTime = this.media.currentTime;
            this.updateBuffered();
          }
        }}
        @progress=${() => this.updateBuffered()}
        @play=${() => {
          if (this.media) {
            claimAudioPlayback(this.media, () => undefined);
          }
          this.playing = true;
        }}
        @pause=${() => {
          this.playing = false;
        }}
        @ended=${() => {
          if (this.media) {
            releaseAudioPlayback(this.media);
          }
          this.playing = false;
        }}
        @error=${() => {
          if (this.media) {
            releaseAudioPlayback(this.media);
          }
          this.playing = false;
          this.onUnavailable?.();
        }}
      ></audio>
    `;
  }
}

declare global {
  interface HTMLElementTagNameMap {
    "jt-audio-player": JtAudioPlayer;
  }
}
