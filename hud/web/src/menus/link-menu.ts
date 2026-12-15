import { handleCopyButton } from "../lib/copy-button";
import { resolveAsciiShortcutKey } from "./keyboard-shortcuts";
import {
  announceMenu,
  focusFirstItem,
  focusMenuOnOpen,
  menuContainer,
  onMenuDismiss,
  placeContextMenu,
  rememberMenuOwner,
} from "./menu-surface";

export type LinkMenu = { element: HTMLElement; remove(): void };

export function mountLinkMenu(options: {
  anchor: HTMLAnchorElement;
  url: URL;
  x: number;
  y: number;
  close: (expected: LinkMenu) => void;
  openExternal: () => void;
  openInline?: () => void;
}): LinkMenu | null {
  const container = menuContainer(options.anchor);
  if (!container.isConnected) return null;
  announceMenu();
  const menu = document.createElement("div");
  menu.className = "chat-reply-context-menu native-link-menu";
  menu.setAttribute("role", "menu");
  menu.setAttribute("aria-label", "Link actions");
  menu.tabIndex = -1;
  rememberMenuOwner(menu, options.anchor);
  const listeners = new AbortController();
  const result: LinkMenu = {
    element: menu,
    remove() {
      listeners.abort();
      menu.remove();
    },
  };
  const close = () => options.close(result);
  const restoreFocus = () => {
    if (options.anchor.isConnected)
      options.anchor.focus({ preventScroll: true });
  };
  const append = (
    label: string,
    shortcut: string,
    action: (event: MouseEvent) => void,
  ) => {
    const button = document.createElement("button");
    button.type = "button";
    button.setAttribute("role", "menuitem");
    button.setAttribute("aria-keyshortcuts", shortcut.toUpperCase());
    button.dataset.shortcut = shortcut;
    const text = document.createElement("span");
    text.dataset.copyLabel = "";
    text.textContent = label;
    const hint = document.createElement("span");
    hint.dataset.shortcutHint = "";
    hint.setAttribute("aria-hidden", "true");
    hint.textContent = shortcut.toUpperCase();
    button.append(text, hint);
    button.addEventListener("click", action);
    menu.append(button);
  };
  if (options.openInline) {
    append("Open inside JT", "s", () => {
      restoreFocus();
      close();
      options.openInline?.();
    });
  }
  append("Open in default browser", "b", () => {
    restoreFocus();
    close();
    options.openExternal();
  });
  append("Copy link", "c", (event) => {
    void handleCopyButton(event, options.url.href, "Copy link").then(
      (copied) => {
        if (copied && menu.isConnected) {
          restoreFocus();
          close();
        }
      },
    );
  });
  container.append(menu);
  placeContextMenu(menu, options.x, options.y);
  onMenuDismiss(close, listeners.signal, options.anchor);
  focusMenuOnOpen(menu, [
    ...menu.querySelectorAll<HTMLButtonElement>("button:not(:disabled)"),
  ]);
  document.addEventListener(
    "keydown",
    (event) => {
      if (event.defaultPrevented) return;
      if (event.key === "Escape") {
        event.preventDefault();
        event.stopPropagation();
        restoreFocus();
        close();
        return;
      }
      if (event.key === "Tab" && menu.contains(document.activeElement)) {
        restoreFocus();
        close();
        return;
      }
      if (event.key === "ArrowDown" || event.key === "ArrowUp") {
        event.preventDefault();
        const buttons = [
          ...menu.querySelectorAll<HTMLButtonElement>("button:not(:disabled)"),
        ];
        const current = buttons.indexOf(
          document.activeElement as HTMLButtonElement,
        );
        if (current < 0) {
          focusFirstItem(
            event.key === "ArrowDown" ? buttons : buttons.reverse(),
          );
          return;
        }
        const next = current + (event.key === "ArrowDown" ? 1 : -1);
        buttons[(next + buttons.length) % buttons.length]?.focus();
        return;
      }
      if (event.metaKey || event.ctrlKey || event.altKey) return;
      const key = resolveAsciiShortcutKey(event);
      const button =
        key &&
        menu.querySelector<HTMLButtonElement>(`[data-shortcut="${key}"]`);
      if (button && !button.disabled) {
        event.preventDefault();
        event.stopPropagation();
        button.click();
      }
    },
    { capture: true, signal: listeners.signal },
  );
  requestAnimationFrame(() => {
    if (!menu.isConnected || listeners.signal.aborted) return;
    const outside = (event: MouseEvent) => {
      if (!menu.contains(event.target as Node | null)) close();
    };
    document.addEventListener("click", outside, { signal: listeners.signal });
    document.addEventListener("contextmenu", outside, {
      capture: true,
      signal: listeners.signal,
    });
  });
  return result;
}
