import { afterEach, describe, expect, it, vi } from "vitest";
import "./audio-player.ts";

type JtAudioPlayer = HTMLElementTagNameMap["jt-audio-player"];

function setMediaNumber(media: HTMLMediaElement, property: "currentTime" | "duration", value: number) {
  Object.defineProperty(media, property, { configurable: true, writable: true, value });
}

async function createPlayer(): Promise<{ player: JtAudioPlayer; media: HTMLAudioElement }> {
  const player = document.createElement("jt-audio-player");
  player.src = "https://example.com/briefing.mp3";
  player.label = "briefing.mp3";
  document.body.append(player);
  await player.updateComplete;
  const media = player.querySelector<HTMLAudioElement>("audio")!;
  setMediaNumber(media, "duration", 80);
  setMediaNumber(media, "currentTime", 20);
  media.dispatchEvent(new Event("loadedmetadata"));
  await player.updateComplete;
  return { player, media };
}

describe("audio player keys", () => {
  afterEach(() => {
    document.body.replaceChildren();
    vi.restoreAllMocks();
  });

  it("seeks five seconds with every arrow key on the focused seek slider", async () => {
    const { player, media } = await createPlayer();
    const seek = player.querySelector<HTMLInputElement>(".chat-audio-player__seek")!;
    seek.value = "35";
    seek.dispatchEvent(new Event("input", { bubbles: true }));
    expect(media.currentTime).toBe(35);

    for (const [key, time] of [
      ["ArrowRight", 40],
      ["ArrowUp", 45],
      ["ArrowLeft", 40],
      ["ArrowDown", 35],
    ] as const) {
      const event = new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true });
      seek.dispatchEvent(event);
      expect(event.defaultPrevented).toBe(true);
      expect(media.currentTime).toBe(time);
    }
  });

  it("leaves Space on the seek slider to the slider", async () => {
    const { player } = await createPlayer();
    const play = vi.spyOn(HTMLMediaElement.prototype, "play").mockResolvedValue(undefined);
    const seek = player.querySelector<HTMLInputElement>(".chat-audio-player__seek")!;
    const event = new KeyboardEvent("keydown", { key: " ", bubbles: true, cancelable: true });
    seek.dispatchEvent(event);
    expect(event.defaultPrevented).toBe(false);
    expect(play).not.toHaveBeenCalled();
  });

  it("seeks with left and right and toggles with Space on the player itself", async () => {
    const { player, media } = await createPlayer();
    const play = vi.spyOn(HTMLMediaElement.prototype, "play").mockResolvedValue(undefined);
    const controls = player.querySelector<HTMLElement>(".chat-audio-player")!;
    controls.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowRight", bubbles: true }));
    expect(media.currentTime).toBe(25);
    controls.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowUp", bubbles: true }));
    expect(media.currentTime).toBe(25);
    controls.dispatchEvent(new KeyboardEvent("keydown", { key: " ", bubbles: true }));
    expect(play).toHaveBeenCalledOnce();
  });

  it("names the player and states the slider position as time", async () => {
    const { player } = await createPlayer();
    const controls = player.querySelector<HTMLElement>(".chat-audio-player")!;
    expect(controls.getAttribute("role")).toBe("group");
    expect(controls.getAttribute("aria-label")).toBe("briefing.mp3");
    expect(
      player.querySelector(".chat-audio-player__seek")!.getAttribute("aria-valuetext"),
    ).toBe("0:20 / 1:20");
    expect(player.querySelector(".chat-audio-player__volume")!.hasAttribute("aria-pressed")).toBe(
      false,
    );
  });
});
