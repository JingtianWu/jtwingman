import { afterEach, describe, expect, it, vi } from "vitest";
import { showFilePreview } from "./file-preview.ts";

afterEach(() => {
  document.body.replaceChildren();
  vi.unstubAllGlobals();
});

it("copies a code block from a Markdown preview with the block's own Copy button", async () => {
  const notes = "# Notes\n\n```ts\nconst answer = 42;\n```\n";
  vi.stubGlobal("fetch", vi.fn(async () => new Response(notes)));
  const writeText = vi.fn(async () => undefined);
  vi.stubGlobal("navigator", { clipboard: { writeText } });
  const preview = document.createElement("jt-text-preview");
  preview.label = "notes.md";
  preview.src = "jt-attachment://stored/notes.md";
  document.body.append(preview);
  await vi.waitFor(() => expect(preview.querySelector(".code-block-copy")).not.toBeNull());

  preview.querySelector<HTMLButtonElement>(".code-block-copy")!.click();

  await vi.waitFor(() => expect(writeText).toHaveBeenCalledWith("const answer = 42;"));
});

describe("a PDF preview", () => {
  afterEach(() => {
    // The page goes first: its dialog closes through the stubs.
    document.body.replaceChildren();
    Reflect.deleteProperty(HTMLDialogElement.prototype, "showModal");
    Reflect.deleteProperty(HTMLDialogElement.prototype, "close");
    Reflect.deleteProperty(Element.prototype, "getAnimations");
  });

  async function openPdf(readable: boolean) {
    HTMLDialogElement.prototype.showModal = function () {
      this.open = true;
    };
    HTMLDialogElement.prototype.close = function () {
      this.open = false;
    };
    Element.prototype.getAnimations = () => [];
    vi.stubGlobal("fetch", vi.fn(async () => new Response(null, { status: 206 })));
    const asked: unknown[] = [];
    vi.stubGlobal("webkit", {
      messageHandlers: {
        attachment: {
          postMessage: async (message: unknown) => {
            asked.push(message);
            return { ok: true, readable };
          },
        },
      },
    });
    void showFilePreview({ name: "report.pdf", mimeType: "application/pdf", path: "/data/a1/report.pdf" });
    return asked;
  }

  it("shows Preview unavailable, with Open and Show in Finder, when the PDF cannot be drawn", async () => {
    const asked = await openPdf(false);

    await vi.waitFor(() => expect(document.querySelector(".file-preview__unavailable")).not.toBeNull());
    expect(asked).toEqual([{ type: "check-pdf", path: "/data/a1/report.pdf" }]);
    expect(document.querySelector("iframe")).toBeNull();
    expect([...document.querySelectorAll(".file-preview__unavailable button")].map((button) => button.textContent)).toEqual([
      "Open",
      "Show in Finder",
    ]);
  });

  it("shows the PDF once the shell says it can be drawn", async () => {
    await openPdf(true);

    await vi.waitFor(() => expect(document.querySelector("iframe.file-preview__frame")).not.toBeNull());
    expect(document.querySelector(".file-preview__unavailable")).toBeNull();
  });
});

describe("a video preview", () => {
  afterEach(() => {
    // The page goes first: its dialog closes through the stubs.
    document.body.replaceChildren();
    Reflect.deleteProperty(document, "elementFromPoint");
    Reflect.deleteProperty(HTMLDialogElement.prototype, "showModal");
    Reflect.deleteProperty(HTMLDialogElement.prototype, "close");
    Reflect.deleteProperty(Element.prototype, "getAnimations");
  });

  /** Opens a stored video and stands in for the media element, which the test DOM does not play. */
  async function openVideo() {
    HTMLDialogElement.prototype.showModal = function () {
      this.open = true;
    };
    HTMLDialogElement.prototype.close = function () {
      this.open = false;
    };
    Element.prototype.getAnimations = () => [];
    const frames: FrameRequestCallback[] = [];
    vi.stubGlobal("requestAnimationFrame", (callback: FrameRequestCallback) => frames.push(callback));
    vi.stubGlobal("fetch", vi.fn(async () => new Response(null, { status: 206 })));
    let closed = false;
    void showFilePreview({ name: "clip.mp4", mimeType: "video/mp4", path: "/data/a1/clip.mp4" }).then(() => {
      closed = true;
    });
    const viewer = document.querySelector("jt-image-viewer")!;
    await viewer.updateComplete;
    for (const callback of frames.splice(0)) callback(0);
    const video = viewer.querySelector("video")!;
    const media = { paused: true, ended: false, currentTime: 30, duration: 120, volume: 1, muted: false };
    for (const key of Object.keys(media) as (keyof typeof media)[]) {
      Object.defineProperty(video, key, {
        get: () => media[key],
        set: (value: never) => {
          media[key] = value;
        },
      });
    }
    video.play = vi.fn(async () => {
      media.paused = false;
    });
    video.pause = vi.fn(() => {
      media.paused = true;
    });
    const stage = viewer.querySelector<HTMLElement>(".jt-image-viewer__stage")!;
    const press = (key: string, init: KeyboardEventInit = {}) => {
      const down = new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true, ...init });
      (document.activeElement ?? stage).dispatchEvent(down);
      return down;
    };
    const release = (key: string) => (document.activeElement ?? stage).dispatchEvent(new KeyboardEvent("keyup", { key, bubbles: true }));
    return { viewer, video, media, stage, press, release, closed: () => closed };
  }

  function pointer(type: string, target: Element, x: number, y: number) {
    const event = new MouseEvent(type, { bubbles: true, cancelable: true, button: 0, clientX: x, clientY: y });
    Object.defineProperties(event, { pointerId: { value: 1 }, isPrimary: { value: true } });
    target.dispatchEvent(event);
  }

  it("shows the video in the viewer, focusable, and gives the viewer focus on opening", async () => {
    const { viewer, video, stage } = await openVideo();

    expect(video.getAttribute("tabindex")).toBe("0");
    expect(video.hasAttribute("controls")).toBe(true);
    expect(viewer.querySelector("img")).toBeNull();
    expect(document.activeElement).toBe(stage);
  });

  it("plays and pauses with Space and K, once per press, and not with a modifier", async () => {
    const { video, media, press, release } = await openVideo();

    expect(press(" ").defaultPrevented).toBe(true);
    expect(media.paused).toBe(false);
    // Held: the repeats do not toggle again.
    press(" ");
    press(" ");
    expect(video.pause).not.toHaveBeenCalled();
    release(" ");

    press("k");
    release("k");
    expect(media.paused).toBe(true);

    expect(press(" ", { metaKey: true }).defaultPrevented).toBe(false);
    release(" ");
    expect(media.paused).toBe(true);
  });

  it("leaves Space to a focused button", async () => {
    const { viewer, media, press } = await openVideo();
    const button = document.createElement("button");
    viewer.querySelector(".jt-image-viewer__stage")!.append(button);
    button.focus();

    expect(press(" ").defaultPrevented).toBe(false);
    expect(media.paused).toBe(true);
  });

  it("seeks, jumps, changes the volume, mutes and loops with its keys", async () => {
    const { video, media, press, release } = await openVideo();
    const tap = (key: string) => {
      press(key);
      release(key);
    };

    tap("ArrowRight");
    expect(media.currentTime).toBe(40);
    tap("ArrowLeft");
    tap("ArrowLeft");
    expect(media.currentTime).toBe(20);
    tap("5");
    expect(media.currentTime).toBe(60);
    tap("0");
    expect(media.currentTime).toBe(0);

    tap("ArrowDown");
    expect(media.volume).toBeCloseTo(0.9);
    tap("ArrowUp");
    tap("ArrowUp");
    expect(media.volume).toBe(1);

    tap("m");
    expect(media.muted).toBe(true);
    // Raising the volume of a muted video starts from silence and unmutes it.
    tap("ArrowUp");
    expect(media.muted).toBe(false);
    expect(media.volume).toBeCloseTo(0.1);

    tap("l");
    expect(video.loop).toBe(true);
  });

  it("closes on a still click on the backdrop, but not on a drag that ends there", async () => {
    const { video, stage, closed } = await openVideo();
    document.elementFromPoint = () => stage;

    pointer("pointerdown", video, 700, 600);
    pointer("pointerup", stage, 700, 840);
    await Promise.resolve();
    expect(closed()).toBe(false);

    pointer("pointerdown", stage, 700, 840);
    pointer("pointerup", stage, 701, 841);
    await vi.waitFor(() => expect(closed()).toBe(true));
  });

  it("shows Preview unavailable, with Open and Show in Finder, when the video cannot play", async () => {
    const { video } = await openVideo();

    video.dispatchEvent(new Event("error"));

    await vi.waitFor(() => expect(document.querySelector(".file-preview__unavailable")).not.toBeNull());
    expect(document.querySelector("jt-image-viewer")).toBeNull();
    expect([...document.querySelectorAll(".file-preview__unavailable button")].map((button) => button.textContent)).toEqual([
      "Open",
      "Show in Finder",
    ]);
  });
});
