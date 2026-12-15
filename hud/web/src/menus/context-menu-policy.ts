import { usesNativeContextMenu } from "./chat-context-copy";
import { selectionIntersectsElement } from "./chat-context-menu";
import { startLinkRouting } from "./link-routing";
import { trackMenuInput } from "./menu-surface";

/// Application actions run first. Only content with a useful native menu reaches the web view.
export function connectContextMenus(): () => void {
  const listeners = new AbortController();
  trackMenuInput(listeners.signal);
  startLinkRouting(listeners.signal);
  window.addEventListener(
    "contextmenu",
    (event) => {
      if (event.defaultPrevented || usesNativeContextMenu(event.composedPath()))
        return;
      const target = event
        .composedPath()
        .find((item): item is Element => item instanceof Element);
      const selection = window.getSelection();
      if (
        target &&
        !target.matches("html, body, button") &&
        !target.closest("button, [role=menu]")
      ) {
        // A selection in another message must not turn empty chrome into a native menu.
        const content = target.closest(
          ".chat-bubble, .chat-text, pre, code, table",
        );
        if (content && selectionIntersectsElement(selection, content)) return;
      }
      event.preventDefault();
    },
    { signal: listeners.signal },
  );
  return () => listeners.abort();
}
