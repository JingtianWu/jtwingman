const owners = new WeakMap<Element, Element>();
const OPENING = "jt-context-menu-opening";
export const PRESENTATION_CHANGED = "jt-presentation-changed";

export function rememberMenuOwner(menu: Element, target: Element): void {
  owners.set(menu, target);
}

function originalOwner(target: Element): Element {
  const surface = target.closest(
    ".chat-reply-context-menu, .chat-confirm-popover",
  );
  return surface && owners.has(surface)
    ? originalOwner(owners.get(surface)!)
    : target;
}

export function menuContainer(target: Element): HTMLElement {
  return originalOwner(target).closest<HTMLElement>("dialog") ?? document.body;
}

export function viewportBounds() {
  const viewport = window.visualViewport;
  const left = viewport?.offsetLeft ?? 0;
  const top = viewport?.offsetTop ?? 0;
  return {
    left,
    top,
    right: left + (viewport?.width ?? window.innerWidth),
    bottom: top + (viewport?.height ?? window.innerHeight),
  };
}

export function placeContextMenu(
  menu: HTMLElement,
  x: number,
  y: number,
): void {
  const bounds = viewportBounds();
  menu.style.maxWidth = `${Math.max(0, bounds.right - bounds.left - 16)}px`;
  menu.style.maxHeight = `${Math.max(0, bounds.bottom - bounds.top - 16)}px`;
  const rect = menu.getBoundingClientRect();
  menu.style.left = `${Math.max(bounds.left + 8, Math.min(x, bounds.right - rect.width - 8))}px`;
  menu.style.top = `${Math.max(bounds.top + 8, Math.min(y, bounds.bottom - rect.height - 8))}px`;
}

export function announceMenu(): void {
  document.dispatchEvent(new Event(OPENING));
}

export function onMenuDismiss(
  close: () => void,
  signal: AbortSignal,
  target?: Element,
): void {
  document.addEventListener(OPENING, close, { signal });
  document.addEventListener(PRESENTATION_CHANGED, close, { signal });
  window.addEventListener("resize", close, { signal });
  if (target) {
    const dialog = target.closest("dialog");
    const observer = new MutationObserver(() => {
      if (!target.isConnected || (dialog && !dialog.open)) close();
    });
    observer.observe(document.body, {
      childList: true,
      subtree: true,
      attributes: true,
      attributeFilter: ["open"],
    });
    signal.addEventListener("abort", () => observer.disconnect(), {
      once: true,
    });
  }
}

let usingKeyboard = false;

/// Keyboard use lasts until the pointer next moves or presses.
export function trackMenuInput(signal: AbortSignal): void {
  usingKeyboard = false;
  // Capture sets the mode before any handler opens a menu in response to the event.
  const handlePointer = () => {
    usingKeyboard = false;
  };
  const handleKeyDown = () => {
    usingKeyboard = true;
  };
  document.addEventListener("keydown", handleKeyDown, { capture: true, signal });
  document.addEventListener("pointerdown", handlePointer, { capture: true, signal });
  document.addEventListener("pointermove", handlePointer, { capture: true, signal });
}

/// Focuses the first candidate that takes focus.
export function focusFirstItem(candidates: readonly HTMLElement[]): void {
  const previous = document.activeElement;
  for (const candidate of candidates) {
    if (candidate === previous) return;
    candidate.focus({ preventScroll: true });
    if (document.activeElement !== previous) return;
  }
}

/// A menu opened from the keyboard focuses its first item; one opened with the
/// pointer focuses the menu itself, so no item looks selected.
export function focusMenuOnOpen(
  menu: HTMLElement,
  items: readonly HTMLElement[],
): void {
  menu.focus({ preventScroll: true });
  if (usingKeyboard) focusFirstItem(items);
}
