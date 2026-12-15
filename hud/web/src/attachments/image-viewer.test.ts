import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { showImageViewer } from "./image-viewer.ts";

afterEach(() => {
  document.body.replaceChildren();
  vi.unstubAllGlobals();
});

// The display is 1512 × 853; the picture is laid out at 1200 × 800 in its middle.
const SLIDE = { width: 1512, height: 853 };
const PICTURE = { width: 1200, height: 800 };

function rect(left: number, top: number, width: number, height: number): DOMRect {
  return { left, top, width, height, right: left + width, bottom: top + height, x: left, y: top, toJSON: () => ({}) } as DOMRect;
}

function transformOf(image: HTMLElement) {
  const match = /scale\(([-\d.e]+)\) translate\(([-\d.e]+)px, ([-\d.e]+)px\)/.exec(image.style.transform);
  return match ? { scale: Number(match[1]), x: Number(match[2]), y: Number(match[3]) } : { scale: 1, x: 0, y: 0 };
}

async function openViewer() {
  // Frames run when the test says, as the web view runs them after a burst of wheel events.
  const frames: FrameRequestCallback[] = [];
  vi.stubGlobal("requestAnimationFrame", (callback: FrameRequestCallback) => frames.push(callback));
  const flush = () => {
    for (let round = 0; round < 4; round += 1) {
      for (const callback of frames.splice(0)) callback(0);
    }
  };
  const viewer = document.createElement("jt-image-viewer");
  viewer.src = "blob:photo";
  viewer.imageTitle = "photo.png";
  document.body.append(viewer);
  await viewer.updateComplete;
  const stage = viewer.querySelector<HTMLElement>(".jt-image-viewer__stage")!;
  const slide = viewer.querySelector<HTMLElement>(".jt-image-viewer__slide")!;
  const image = viewer.querySelector<HTMLImageElement>("img")!;
  slide.getBoundingClientRect = () => rect(0, 0, SLIDE.width, SLIDE.height);
  // Laid out in the middle of the slide; both boxes are measured from the same ancestor.
  Object.defineProperty(slide, "offsetLeft", { value: 0 });
  Object.defineProperty(slide, "offsetTop", { value: 0 });
  Object.defineProperty(image, "offsetLeft", { value: (SLIDE.width - PICTURE.width) / 2 });
  Object.defineProperty(image, "offsetTop", { value: (SLIDE.height - PICTURE.height) / 2 });
  Object.defineProperty(image, "offsetWidth", { value: PICTURE.width });
  Object.defineProperty(image, "offsetHeight", { value: PICTURE.height });
  // What is drawn is the layout box under the transform applied so far, about its centre.
  image.getBoundingClientRect = () => {
    const { scale, x, y } = transformOf(image);
    return rect(
      SLIDE.width / 2 + scale * (x - PICTURE.width / 2),
      SLIDE.height / 2 + scale * (y - PICTURE.height / 2),
      PICTURE.width * scale,
      PICTURE.height * scale,
    );
  };
  image.dispatchEvent(new Event("load"));
  flush();
  const wheel = (deltaY: number, clientX: number, clientY: number, steps: number) => {
    for (let step = 0; step < steps; step += 1) {
      stage.dispatchEvent(new WheelEvent("wheel", { deltaY, clientX, clientY, bubbles: true, cancelable: true }));
    }
    flush();
  };
  return { image, wheel, flush };
}

it("keeps the picture where it was after quick rounds of wheel zoom at one point", async () => {
  const { image, wheel } = await openViewer();

  for (let round = 0; round < 3; round += 1) {
    wheel(-30, 500, 300, 15);
    expect(transformOf(image).scale).toBeGreaterThan(1);
    wheel(30, 500, 300, 40);
  }

  expect(transformOf(image)).toEqual({ scale: 1, x: 0, y: 0 });
});

it("returns the picture to its place at 1× when zoomed out about another point", async () => {
  const { image, wheel } = await openViewer();

  wheel(-30, 400, 250, 10);
  wheel(30, 1100, 700, 30);

  expect(transformOf(image)).toEqual({ scale: 1, x: 0, y: 0 });
});

it("zooms about the pointer: the point under it stays under it", async () => {
  const { image, wheel } = await openViewer();
  const pointer = { x: 500, y: 300 };
  const before = image.getBoundingClientRect();
  const u = (pointer.x - before.left) / before.width;
  const v = (pointer.y - before.top) / before.height;

  wheel(-30, pointer.x, pointer.y, 6);

  const after = image.getBoundingClientRect();
  expect(after.width).toBeGreaterThan(before.width);
  expect(after.left + u * after.width).toBeCloseTo(pointer.x, 6);
  expect(after.top + v * after.height).toBeCloseTo(pointer.y, 6);
});

describe("opened as a dialog", () => {
  beforeEach(() => {
    HTMLDialogElement.prototype.showModal = function () {
      this.open = true;
    };
    HTMLDialogElement.prototype.close = function () {
      this.open = false;
    };
    Element.prototype.getAnimations = () => [];
  });

  afterEach(() => {
    // The page goes first: its dialog closes through the stubs.
    document.body.replaceChildren();
    Reflect.deleteProperty(HTMLDialogElement.prototype, "showModal");
    Reflect.deleteProperty(HTMLDialogElement.prototype, "close");
    Reflect.deleteProperty(Element.prototype, "getAnimations");
  });

  it("gives the stage focus once the viewer has opened, so its keys act at once", async () => {
    const frames: FrameRequestCallback[] = [];
    vi.stubGlobal("requestAnimationFrame", (callback: FrameRequestCallback) => frames.push(callback));
    void showImageViewer([{ src: "blob:photo", name: "photo.png" }], 0);
    const viewer = document.querySelector("jt-image-viewer")!;
    await viewer.updateComplete;
    for (const callback of frames.splice(0)) callback(0);

    expect(document.activeElement).toBe(viewer.querySelector(".jt-image-viewer__stage"));
  });
});
