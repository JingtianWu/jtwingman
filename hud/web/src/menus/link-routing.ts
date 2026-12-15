import {
  anchorFromNavigationEvent,
  externalHttpLinkFromEvent,
  shouldHandleNavigationClick,
} from "./navigation-click";
import type { LinkMenu } from "./link-menu";
import { onMenuDismiss } from "./menu-surface";

function trustedExternalAppUrl(event: MouseEvent): URL | null {
  if (!event.isTrusted) {
    return null;
  }
  const anchor = anchorFromNavigationEvent(event);
  if (
    !anchor ||
    anchor.hasAttribute("download") ||
    anchor.hasAttribute("data-file-path")
  ) {
    return null;
  }
  try {
    const url = new URL(anchor.href, window.location.href);
    return url.protocol === "mailto:" || url.protocol === "tel:" ? url : null;
  } catch {
    return null;
  }
}

export function startLinkRouting(signal: AbortSignal): void {
  const handler = window.webkit?.messageHandlers.externalLink;
  if (!handler || signal.aborted) return;
  const postMessage = handler.postMessage.bind(handler);
  let menu: LinkMenu | null = null;
  let menuModule: Promise<typeof import("./link-menu")> | undefined;
  let menuRequest = 0;
  let disposed = false;
  const closeMenu = (expected?: LinkMenu) => {
    if (expected && menu !== expected) return;
    menuRequest += 1;
    menu?.remove();
    menu = null;
  };
  // Invalidate a pending lazy import as well as a menu already mounted.
  onMenuDismiss(() => closeMenu(), signal);
  const showMenu = async (
    event: MouseEvent,
    anchor: HTMLAnchorElement,
    url: URL,
  ) => {
    closeMenu();
    const request = menuRequest;
    const { mountLinkMenu } = await (menuModule ??= import("./link-menu"));
    if (
      disposed ||
      signal.aborted ||
      request !== menuRequest ||
      !anchor.isConnected
    )
      return;
    menu = mountLinkMenu({
      anchor,
      url,
      x: event.clientX,
      y: event.clientY,
      close: closeMenu,
      openExternal: () => {
        try {
          postMessage({ type: "open-link", url: url.href, target: "external" });
        } catch (error) {
          console.error("JT could not open the link", error);
        }
      },
    });
  };
  // Web links open through the shell's new-window handling; mail and phone links are posted here.
  const handleClick = (event: MouseEvent) => {
    if (!shouldHandleNavigationClick(event)) return;
    const appUrl = trustedExternalAppUrl(event);
    if (!appUrl) return;
    try {
      postMessage({
        type: "open-link",
        url: appUrl.href,
        target: "external",
      });
    } catch {
      return;
    }
    closeMenu();
    event.preventDefault();
  };
  // Run after target/document handlers so cancelled application actions remain authoritative.
  window.addEventListener("click", handleClick, { signal });
  document.addEventListener(
    "contextmenu",
    (event) => {
      if (event.defaultPrevented) return;
      const link = externalHttpLinkFromEvent(event);
      if (!link) {
        closeMenu();
        return;
      }
      event.preventDefault();
      event.stopPropagation();
      void showMenu(event, link.anchor, link.url).catch((error: unknown) => {
        menuModule = undefined;
        if (!disposed)
          console.error(
            "JT link menu failed to load; right-click to retry",
            error,
          );
      });
    },
    { capture: true, signal },
  );
  signal.addEventListener(
    "abort",
    () => {
      disposed = true;
      closeMenu();
    },
    { once: true },
  );
}
