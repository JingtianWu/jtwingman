import { attachmentMenuActions } from "../attachments/attachment-menu";
import type { AttachmentElement, AttachmentTarget } from "../attachments/sent-attachments";
import { handleCopyButton } from "../lib/copy-button";
import {
  resolveChatContextCopy,
  usesNativeContextMenu,
} from "./chat-context-copy";
import {
  dismissConfirmedActionPopovers,
  openChatRewindConfirmation,
} from "./chat-message-confirmation";
import {
  menuContainer,
  placeContextMenu,
  rememberMenuOwner,
  announceMenu,
  focusFirstItem,
  focusMenuOnOpen,
  onMenuDismiss,
} from "./menu-surface";

export type MessageReplyTarget = {
  messageId: string;
  text: string;
  senderLabel?: string | null;
  sourceMessageId?: string | null;
};
export type MessageActionDetails = {
  copyMarkdown?: string;
  replyTarget?: MessageReplyTarget;
};
export type TranscriptInteractionProps = {
  paneId: string;
  runActive?: boolean;
  runWorking?: boolean;
  onSetReply?: (target: MessageReplyTarget) => void;
  onRewindMessage?: (entryId: string) => Promise<boolean> | boolean;
  onForkMessage?: (entryId: string) => Promise<void> | void;
  onFocusComposer?: () => void;
};

let activeReplyContextMenu: {
  element: HTMLElement;
  paneId: string;
  listeners: AbortController;
} | null = null;

export function removeReplyContextMenu(paneId?: string) {
  const owner = activeReplyContextMenu;
  if (paneId && paneId !== owner?.paneId) {
    return;
  }
  if (owner) {
    dismissConfirmedActionPopovers(owner.element);
    owner.element.remove();
  }
  activeReplyContextMenu = null;
  const fallbackMenu = document.querySelector<HTMLElement>(
    ".chat-reply-context-menu",
  );
  if (fallbackMenu) {
    dismissConfirmedActionPopovers(fallbackMenu);
    fallbackMenu.remove();
  }
  owner?.listeners.abort();
}

function createReplyContextMenuButton(onClick: () => void): HTMLButtonElement {
  const button = document.createElement("button");
  button.type = "button";
  button.setAttribute("role", "menuitem");
  button.setAttribute("aria-label", "Reply to message");
  button.textContent = "Reply";
  button.addEventListener("click", onClick);
  return button;
}

function createMessageActionContextButton(params: {
  label: string;
  disabled: boolean;
  tooltip: string;
  onClick: (event: Event) => void;
}): { element: HTMLElement; button: HTMLButtonElement } {
  const button = document.createElement("button");
  button.type = "button";
  button.disabled = params.disabled;
  button.setAttribute("role", "menuitem");
  const label = document.createElement("span");
  label.dataset.copyLabel = "";
  label.textContent = params.label;
  button.append(label);
  button.addEventListener("click", params.onClick);
  const tooltip = document.createElement("span");
  tooltip.title = params.tooltip;
  tooltip.append(button);
  return { element: tooltip, button };
}

/** An attachment's menu: Preview, Open, Show in Finder and Copy, as it offers them. */
export function openAttachmentContextMenu(
  event: MouseEvent,
  target: Element,
  attachment: AttachmentTarget,
  props: Pick<TranscriptInteractionProps, "paneId" | "onFocusComposer">,
) {
  const actions = attachmentMenuActions(attachment);
  if (actions.length === 0) {
    return;
  }
  event.preventDefault();
  event.stopPropagation();
  removeReplyContextMenu();
  announceMenu();
  const menu = document.createElement("div");
  menu.className = "chat-reply-context-menu";
  menu.setAttribute("role", "menu");
  menu.setAttribute("aria-label", "Attachment actions");
  menu.tabIndex = -1;
  menu.style.left = `${event.clientX}px`;
  menu.style.top = `${event.clientY}px`;
  const focusCandidates: HTMLButtonElement[] = [];
  for (const action of actions) {
    const item = createMessageActionContextButton({
      label: action.label,
      disabled: false,
      tooltip: action.label,
      onClick: () => {
        removeReplyContextMenu(props.paneId);
        action.run();
      },
    });
    menu.append(item.element);
    focusCandidates.push(item.button);
  }
  presentContextMenu(menu, focusCandidates, target, event, props);
}

export function selectionIntersectsElement(
  selection: Selection | null,
  element: Element,
): boolean {
  if (!selection || selection.isCollapsed) {
    return false;
  }
  for (let index = 0; index < selection.rangeCount; index += 1) {
    if (selection.getRangeAt(index).intersectsNode(element)) {
      return true;
    }
  }
  return false;
}

export function handleTranscriptContextMenu(
  event: MouseEvent,
  props: TranscriptInteractionProps,
) {
  if (event.defaultPrevented) {
    return;
  }
  const target = event
    .composedPath()
    .find((item): item is Element => item instanceof Element);
  if (!target) {
    return;
  }
  // An attachment's own menu, its picture included, comes before the web view's.
  const attachment = target.closest<AttachmentElement>("[data-attachment]")?.attachmentTarget;
  if (attachment) {
    openAttachmentContextMenu(event, target, attachment, props);
    return;
  }
  if (usesNativeContextMenu(event.composedPath())) {
    return;
  }
  const bubble = target.closest<
    HTMLElement & { messageActions?: MessageActionDetails | null }
  >(".chat-bubble");
  const group = bubble?.closest<HTMLElement>(".chat-group");
  if (group?.querySelector(".chat-reading-indicator, .chat-bubble.streaming")) {
    return;
  }
  const contentCopy = resolveChatContextCopy(target);
  const selection = window.getSelection();
  const selectedText = selectionIntersectsElement(selection, bubble ?? target)
    ? selection?.toString()
    : "";
  // The menu and footer consume the same target, including attachment-only replies.
  const replyTarget = bubble?.messageActions?.replyTarget;
  const entryId = bubble?.dataset.entryId?.trim() ?? "";
  const messageId = bubble?.dataset.messageId?.trim() ?? "";
  const isUserMessage = group?.classList.contains("user") && Boolean(entryId);
  // Grouped rows can contain several bubbles. Match the clicked bubble to its
  // own action owner so copy never targets a sibling message.
  const actionOwner = [
    ...(group?.querySelectorAll<HTMLElement>("[data-message-actions-for]") ??
      []),
  ].find((element) => element.dataset.messageActionsFor === messageId);
  const copyButton =
    actionOwner?.querySelector<HTMLButtonElement>(".chat-copy-btn");
  const ownsRunFrame =
    group?.dataset.chatRowKey?.startsWith("agent-run:") === true;
  const canReply = Boolean(
    replyTarget && props.onSetReply && (!ownsRunFrame || actionOwner),
  );
  const canRewind =
    isUserMessage && typeof props.onRewindMessage === "function";
  const copyMarkdown = bubble?.messageActions?.copyMarkdown;
  const canCopy = Boolean(copyButton || copyMarkdown);
  const canFork = isUserMessage && typeof props.onForkMessage === "function";
  if (
    !canReply &&
    !canRewind &&
    !canCopy &&
    !canFork &&
    !selectedText &&
    !contentCopy?.text
  ) {
    return;
  }

  event.preventDefault();
  event.stopPropagation();
  removeReplyContextMenu();
  announceMenu();
  const menu = document.createElement("div");
  menu.className = "chat-reply-context-menu";
  menu.setAttribute("role", "menu");
  menu.setAttribute("aria-label", "Message actions");
  menu.tabIndex = -1;
  menu.style.left = `${event.clientX}px`;
  menu.style.top = `${event.clientY}px`;
  const focusCandidates: HTMLButtonElement[] = [];
  const appendCopyAction = (label: string, text: string) => {
    if (!text) {
      return;
    }
    const action = createMessageActionContextButton({
      label,
      disabled: false,
      tooltip: label,
      onClick: (copyEvent) => {
        void handleCopyButton(copyEvent, text, label).then((copied) => {
          if (copied && activeReplyContextMenu?.element === menu) {
            removeReplyContextMenu(props.paneId);
          }
        });
      },
    });
    menu.append(action.element);
    focusCandidates.push(action.button);
  };
  if (selectedText) {
    appendCopyAction("Copy", selectedText);
  }
  if (contentCopy) {
    appendCopyAction(contentCopy.label, contentCopy.text);
  }
  if (canReply && replyTarget) {
    const replyButton = createReplyContextMenuButton(() => {
      props.onSetReply?.(replyTarget);
      removeReplyContextMenu();
      props.onFocusComposer?.();
    });
    menu.append(replyButton);
    focusCandidates.push(replyButton);
  }
  const working = Boolean(props.runActive || props.runWorking);
  if (canRewind) {
    const action = createMessageActionContextButton({
      label: "Rewind to here",
      disabled: working,
      tooltip: working
        ? "Rewind is unavailable while JT is working"
        : "Rewind to here",
      onClick: () => {
        openChatRewindConfirmation(action.button, () => {
          removeReplyContextMenu();
          void Promise.resolve(props.onRewindMessage?.(entryId)).then(
            (rewound) => {
              if (rewound) {
                props.onFocusComposer?.();
              }
            },
          );
        });
      },
    });
    action.element.classList.add("chat-confirm-wrap", "chat-rewind-wrap");
    menu.append(action.element);
    focusCandidates.push(action.button);
  }
  if (copyMarkdown && !copyButton) {
    appendCopyAction("Copy as Markdown", copyMarkdown);
  } else if (copyButton) {
    const action = createMessageActionContextButton({
      label: "Copy as Markdown",
      disabled: false,
      tooltip: "Copy as Markdown",
      onClick: () => {
        removeReplyContextMenu();
        copyButton?.click();
      },
    });
    menu.append(action.element);
    focusCandidates.push(action.button);
  }
  if (canFork) {
    const action = createMessageActionContextButton({
      label: "Fork from here",
      disabled: working,
      tooltip: working
        ? "Fork is unavailable while JT is working"
        : "Fork from here",
      onClick: () => {
        removeReplyContextMenu();
        void props.onForkMessage?.(entryId);
      },
    });
    menu.append(action.element);
    focusCandidates.push(action.button);
  }
  presentContextMenu(menu, focusCandidates, target, event, props);
}

/** Mounts, places and dismisses a context menu, as every chat menu does. */
function presentContextMenu(
  menu: HTMLElement,
  focusCandidates: HTMLButtonElement[],
  target: Element,
  event: MouseEvent,
  props: Pick<TranscriptInteractionProps, "paneId" | "onFocusComposer">,
) {
  // Expanded tables live in a native modal. Its context menu must stay inside
  // that top layer, otherwise the browser makes the body portal inert.
  rememberMenuOwner(menu, target);
  menuContainer(target).appendChild(menu);
  const owner = {
    element: menu,
    paneId: props.paneId,
    listeners: new AbortController(),
  };
  activeReplyContextMenu = owner;
  onMenuDismiss(
    () => removeReplyContextMenu(props.paneId),
    owner.listeners.signal,
    target,
  );

  placeContextMenu(menu, event.clientX, event.clientY);
  focusMenuOnOpen(
    menu,
    focusCandidates.filter((button) => !button.disabled),
  );
  requestAnimationFrame(() => {
    if (!menu.isConnected || activeReplyContextMenu !== owner) {
      return;
    }
    const handleOutsideEvent = (nextEvent: MouseEvent) => {
      if (!menu.contains(nextEvent.target as Node | null)) {
        removeReplyContextMenu();
      }
    };
    const handleKeydown = (nextEvent: KeyboardEvent) => {
      if (
        !nextEvent.defaultPrevented &&
        menu.contains(document.activeElement) &&
        (nextEvent.key === "ArrowDown" || nextEvent.key === "ArrowUp")
      ) {
        nextEvent.preventDefault();
        const buttons = focusCandidates.filter((button) => !button.disabled);
        const current = buttons.indexOf(
          document.activeElement as HTMLButtonElement,
        );
        if (current < 0) {
          focusFirstItem(
            nextEvent.key === "ArrowDown" ? buttons : buttons.reverse(),
          );
        } else {
          const next = current + (nextEvent.key === "ArrowDown" ? 1 : -1);
          buttons[(next + buttons.length) % buttons.length]?.focus();
        }
        return;
      }
      if (nextEvent.key === "Escape") {
        nextEvent.preventDefault();
        nextEvent.stopPropagation();
        removeReplyContextMenu();
        props.onFocusComposer?.();
      }
    };
    const { signal } = owner.listeners;
    document.addEventListener("click", handleOutsideEvent, { signal });
    // Capture closes this owner even when the next menu stops event propagation.
    document.addEventListener("contextmenu", handleOutsideEvent, {
      capture: true,
      signal,
    });
    document.addEventListener("keydown", handleKeydown, { signal });
  });
}
