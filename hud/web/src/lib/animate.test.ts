import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { animateWithClass } from "./animate.ts";

class FakeCSSAnimation {
  finished: Promise<FakeCSSAnimation>;
  settle!: (outcome: "finish" | "cancel") => void;

  constructor(readonly endTime: number) {
    this.finished = new Promise((resolve, reject) => {
      this.settle = (outcome) =>
        outcome === "finish" ? resolve(this) : reject(new DOMException("canceled", "AbortError"));
    });
  }

  get effect() {
    return { getComputedTiming: () => ({ endTime: this.endTime }) };
  }
}

function flushFrame(): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, 20));
}

describe("animateWithClass", () => {
  let animations: FakeCSSAnimation[] = [];

  beforeEach(() => {
    Reflect.set(globalThis, "CSSAnimation", FakeCSSAnimation);
    Element.prototype.getAnimations = () => animations as unknown as Animation[];
  });

  afterEach(() => {
    animations = [];
    Reflect.deleteProperty(Element.prototype, "getAnimations");
    Reflect.deleteProperty(globalThis, "CSSAnimation");
  });

  it("keeps the class until the animation finishes", async () => {
    const el = document.createElement("dialog");
    const show = new FakeCSSAnimation(150);
    animations = [show];
    let done = false;
    const animating = animateWithClass(el, "show").then(() => (done = true));
    await flushFrame();
    expect([el.classList.contains("show"), done]).toEqual([true, false]);
    show.settle("finish");
    await animating;
    expect(el.classList.contains("show")).toBe(false);
  });

  it("settles when the animation is canceled", async () => {
    const el = document.createElement("dialog");
    const hide = new FakeCSSAnimation(150);
    animations = [hide];
    const animating = animateWithClass(el, "hide");
    await flushFrame();
    hide.settle("cancel");
    await animating;
    expect(el.classList.contains("hide")).toBe(false);
  });

  it("does not wait for infinite animations", async () => {
    const el = document.createElement("dialog");
    animations = [new FakeCSSAnimation(Infinity)];
    await animateWithClass(el, "show");
    expect(el.classList.contains("show")).toBe(false);
  });

  it("settles when the class is already present", async () => {
    const el = document.createElement("dialog");
    el.classList.add("show");
    await animateWithClass(el, "show");
    expect(el.classList.contains("show")).toBe(false);
  });
});

// jsdom runs no CSS animations and has no Web Animations API; the test setup answers none, so
// a frame that fires after a test's own stub is gone still settles (the HUD's WebKit has it).
describe("animateWithClass without the page's own Web Animations", () => {
  it("settles with no animations", async () => {
    const el = document.createElement("dialog");
    await animateWithClass(el, "show");
    expect(el.classList.contains("show")).toBe(false);
  });

  it("settles when a test's stub is removed while its frame is pending", async () => {
    const el = document.createElement("dialog");
    Element.prototype.getAnimations = () => [];
    const animating = animateWithClass(el, "hide");
    // A test's cleanup removes its stub before the queued frame runs.
    Reflect.deleteProperty(Element.prototype, "getAnimations");
    await expect(animating).resolves.toBeUndefined();
    expect(el.classList.contains("hide")).toBe(false);
  });
});
