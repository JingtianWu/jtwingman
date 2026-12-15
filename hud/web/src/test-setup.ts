// jsdom has no Web Animations API and runs no CSS animations, while the HUD's WebKit has both.
// Answer "no animations" beneath Element.prototype, where tests put their own stubs and remove
// them in cleanup, so a frame queued before that cleanup still finds the method.
if (!("getAnimations" in Element.prototype)) {
  Object.defineProperty(Node.prototype, "getAnimations", {
    configurable: true,
    writable: true,
    value: (): Animation[] => [],
  });
}

// jsdom lays nothing out, so no size ever changes.
if (!("ResizeObserver" in globalThis)) {
  Object.defineProperty(globalThis, "ResizeObserver", {
    configurable: true,
    writable: true,
    value: class {
      observe(): void {}
      unobserve(): void {}
      disconnect(): void {}
    },
  });
}

// Nothing scrolls in jsdom either.
if (!("scrollIntoView" in Element.prototype)) {
  Object.defineProperty(Element.prototype, "scrollIntoView", { configurable: true, writable: true, value: () => {} });
}
