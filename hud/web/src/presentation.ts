import { MODAL_STATE, type ModalState } from "./lib/modal-layers";
import { PRESENTATION_CHANGED } from "./menus/menu-surface";

export type HudPresentation = {
  panelsOpen: boolean;
  /** A file dragged onto the bar opened the panels, and the drag goes on. */
  dragOpen?: boolean;
};

/// A modal's open state, with how long its dim's fade takes and how far into it the page is,
/// and, when it opens, its dim colour as sRGB components from 0 to 1, so the shell dims the rest
/// of the display to match.
export type PresentationMessage =
  | { type: "collapse" | "layout" }
  /** Whether the chat would take the file being dragged if it were released now. */
  | { type: "drag-over-chat"; over: boolean }
  /** A drag that started in the page: the whole window takes it while it lasts. */
  | { type: "drag"; active: boolean }
  | { type: "modal"; open: true; seconds: number; elapsed: number; dim: [number, number, number, number] }
  | { type: "modal"; open: false; seconds: number; elapsed: number };

export const COLLAPSE_HUD = "collapse-hud";

declare global {
  interface Window {
    hudPresentation: { receive(state: HudPresentation): void };
    hudHitTest(x: number, y: number): boolean;
  }
}

/// The fade of a modal's dim in seconds: its length and how far into it the page is. A dim that
/// does not fade has neither.
function dimFade(modal: HTMLElement): { seconds: number; elapsed: number } {
  const name = getComputedStyle(modal, "::backdrop").animationName;
  const fade = modal
    .getAnimations({ subtree: true })
    .find(
      (animation) =>
        (animation as CSSAnimation).animationName === name &&
        (animation.effect as KeyframeEffect | null)?.target === modal,
    );
  if (!fade) {
    return { seconds: 0, elapsed: 0 };
  }
  return {
    seconds: Number(fade.effect!.getComputedTiming().duration) / 1000,
    elapsed: Number(fade.currentTime ?? 0) / 1000,
  };
}

/// A modal's dim as sRGB components from 0 to 1.
function dimColor(modal: HTMLElement): [number, number, number, number] {
  const [red, green, blue, alpha = 1] = getComputedStyle(modal, "::backdrop").backgroundColor.match(/[\d.]+/g)!.map(Number);
  return [red / 255, green / 255, blue / 255, alpha];
}

/// The shell owns display geometry and presentation; the page follows panel visibility and
/// tells the shell which points of the window are JT's.
export function connectPresentation(left: HTMLElement, right: HTMLElement): () => void {
  const listeners = new AbortController();
  window.hudPresentation = {
    receive(state) {
      document.body.dataset.panelsOpen = String(state.panelsOpen);
      document.body.dataset.dragOpen = String(state.dragOpen === true);
      left.inert = right.inert = !state.panelsOpen;
      document.dispatchEvent(new CustomEvent(PRESENTATION_CHANGED, { detail: state }));
    },
  };
  // Whatever the page draws at a point is JT's; elsewhere clicks reach the apps beneath.
  const hitTest = (x: number, y: number) => {
    const element = document.elementFromPoint(x, y);
    return element !== null && element !== document.body && element !== document.documentElement;
  };
  let pointer: { x: number; y: number; takesMouse: boolean } | undefined;
  window.hudHitTest = (x, y) => {
    pointer = { x, y, takesMouse: hitTest(x, y) };
    return pointer.takesMouse;
  };
  const post = (message: PresentationMessage) =>
    window.webkit.messageHandlers.presentation.postMessage(message);
  // A menu can disappear without a mouse move. Refresh ownership when the page changes
  // beneath the last sampled point, once per frame; the shell then asks again at the current
  // pointer. Frames stop while the HUD is hidden.
  let frame: number | null = null;
  const layout = new MutationObserver(() => {
    frame ??= requestAnimationFrame(() => {
      frame = null;
      if (pointer && hitTest(pointer.x, pointer.y) !== pointer.takesMouse) {
        post({ type: "layout" });
      }
    });
  });
  layout.observe(document.body, { subtree: true, childList: true, attributes: true, characterData: true });
  for (const panel of [left, right]) {
    panel.addEventListener(COLLAPSE_HUD, () => post({ type: "collapse" }), listeners);
  }
  // On its fade's first frame the page tells the shell how far into the fade it is, and the shell
  // joins its own fade there, so the dim around the window changes with the page's and the two
  // meet without an edge. A collapsed HUD draws no frames: it reports at once.
  window.addEventListener(
    MODAL_STATE,
    (event) => {
      const { open, modal } = (event as CustomEvent<ModalState>).detail;
      const report = () =>
        post(
          open
            ? { type: "modal", open, ...dimFade(modal), dim: dimColor(modal) }
            : { type: "modal", open, ...dimFade(modal) },
        );
      if (document.body.dataset.panelsOpen === "true") {
        requestAnimationFrame(report);
      } else {
        report();
      }
    },
    listeners,
  );
  window.hudPresentation.receive({ panelsOpen: false });
  return () => {
    listeners.abort();
    layout.disconnect();
    if (frame !== null) {
      cancelAnimationFrame(frame);
    }
  };
}
