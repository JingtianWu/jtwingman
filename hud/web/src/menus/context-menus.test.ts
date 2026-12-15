/* @vitest-environment jsdom */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { JtChat } from "../components/jt-chat";
import { connectContextMenus } from "./context-menu-policy";
import {
  handleTranscriptContextMenu,
  removeReplyContextMenu,
  type TranscriptInteractionProps,
} from "./chat-context-menu";
import { PRESENTATION_CHANGED } from "./menu-surface";
import { mountLinkMenu } from "./link-menu";
import "../components/jt-menu";
import type { JtMenu } from "../components/jt-menu";

let disconnect: () => void;
let chat: JtChat;
const writeText = vi.fn();
const openExternal = vi.fn();
const open = (target: Element, x = 200, y = 100) => {
  const event = new MouseEvent("contextmenu", {
    bubbles: true,
    cancelable: true,
    clientX: x,
    clientY: y,
    button: 2,
  });
  target.dispatchEvent(event);
  return event;
};
const menu = () =>
  document.querySelector<HTMLElement>(".chat-reply-context-menu");
const action = (label: string) =>
  [...document.querySelectorAll<HTMLButtonElement>('[role="menuitem"]')].find(
    (button) => button.textContent?.trim() === label,
  )!;
const bubble = (id: string) =>
  chat.querySelector<HTMLElement>(`[data-message-id="${id}"]`)!;

beforeEach(async () => {
  writeText.mockReset().mockResolvedValue(undefined);
  openExternal.mockReset();
  vi.stubGlobal("navigator", { clipboard: { writeText } });
  vi.stubGlobal("webkit", {
    messageHandlers: { externalLink: { postMessage: openExternal } },
  });
  vi.stubGlobal(
    "ResizeObserver",
    class {
      observe() {}
      unobserve() {}
      disconnect() {}
    },
  );
  vi.stubGlobal("requestAnimationFrame", (run: FrameRequestCallback) =>
    window.setTimeout(() => run(0), 0),
  );
  vi.stubGlobal("cancelAnimationFrame", (id: number) =>
    window.clearTimeout(id),
  );
  Element.prototype.scrollTo = vi.fn();
  disconnect = connectContextMenus();
  chat = new JtChat();
  chat.rows = [
    {
      kind: "said",
      id: "one",
      role: "user",
      text: "**first**",
      time: 0,
      live: false,
    },
    {
      kind: "said",
      id: "two",
      role: "assistant",
      text: "second",
      time: 0,
      live: false,
    },
  ];
  document.body.append(chat);
  await chat.updateComplete;
});
afterEach(() => {
  disconnect();
  removeReplyContextMenu();
  document.body.replaceChildren();
  window.getSelection()?.removeAllRanges();
  localStorage.clear();
  Reflect.deleteProperty(document, "execCommand");
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

describe("HUD context-menu integration", () => {
  it("copies the clicked message source, never the next message, and cleans up on a conversation switch", async () => {
    expect(open(bubble("one")).defaultPrevented).toBe(true);
    action("Copy as Markdown").click();
    await vi.waitFor(() => expect(writeText).toHaveBeenCalledWith("**first**"));
    open(bubble("two"));
    action("Copy as Markdown").click();
    await vi.waitFor(() =>
      expect(writeText).toHaveBeenLastCalledWith("second"),
    );
    open(bubble("one"));
    chat.showAnotherConversation();
    expect(menu()).toBeNull();
  });

  it("offers selection Copy only for an intersecting selection", async () => {
    const range = document.createRange();
    range.selectNodeContents(bubble("one").querySelector("strong")!);
    window.getSelection()!.addRange(range);
    open(bubble("one"));
    action("Copy").click();
    await vi.waitFor(() => expect(writeText).toHaveBeenCalledWith("first"));
    open(bubble("two"));
    expect(action("Copy")).toBeUndefined();
    expect(action("Copy as Markdown")).toBeDefined();
  });

  it("copies complete code and tab-separated tables through JT's markdown renderer", async () => {
    const code = "  <tag>\n\tline\n" + "more\n".repeat(8);
    chat.rows = [
      {
        kind: "said",
        id: "content",
        role: "assistant",
        text:
          "```xml\n" +
          code +
          "```\n\n| Name | Count |\n| --- | --- |\n| **Alpha** | 2 |",
        time: 0,
        live: false,
      },
    ];
    await chat.updateComplete;
    open(chat.querySelector("code")!);
    action("Copy code").click();
    await vi.waitFor(() =>
      expect(writeText).toHaveBeenLastCalledWith(code.slice(0, -1)),
    );
    open(chat.querySelector("td strong")!);
    action("Copy table").click();
    await vi.waitFor(() =>
      expect(writeText).toHaveBeenLastCalledWith("Name\tCount\nAlpha\t2"),
    );
  });

  it("keeps failed content copy available for retry", async () => {
    writeText.mockRejectedValueOnce(new Error("denied"));
    Object.defineProperty(document, "execCommand", {
      configurable: true,
      value: vi.fn(() => false),
    });
    const pre = document.createElement("pre");
    pre.textContent = "literal";
    bubble("one").append(pre);
    open(pre);
    action("Copy code").click();
    await vi.waitFor(() => expect(action("Copy failed")).toBeDefined());
    action("Copy failed").click();
    await vi.waitFor(() => expect(menu()).toBeNull());
    expect(writeText).toHaveBeenLastCalledWith("literal");
  });

  it.each([
    '<input value="draft">',
    "<textarea>draft</textarea>",
    '<div contenteditable="plaintext-only">draft</div>',
    '<img src="image.png">',
    "<video controls></video>",
    "<audio controls></audio>",
    "<iframe></iframe>",
  ])("preserves a meaningful native menu for %s", (markup) => {
    const owner = document.createElement("div");
    owner.innerHTML = markup;
    bubble("one").append(owner);
    expect(open(owner.firstElementChild!).defaultPrevented).toBe(false);
    expect(menu()).toBeNull();
  });

  it("suppresses empty chrome and unselected streaming menus before WebKit, while preserving streaming selection", async () => {
    expect(open(document.body).defaultPrevented).toBe(true);
    const header = document.createElement("h2");
    document.body.append(header);
    expect(open(header).defaultPrevented).toBe(true);
    chat.rows = [
      {
        kind: "said",
        id: "live",
        role: "assistant",
        text: "still streaming",
        time: 0,
        live: true,
      },
    ];
    await chat.updateComplete;
    expect(open(bubble("live")).defaultPrevented).toBe(true);
    expect(menu()).toBeNull();
    const range = document.createRange();
    range.selectNodeContents(bubble("live"));
    window.getSelection()!.addRange(range);
    expect(open(bubble("live")).defaultPrevented).toBe(false);
    expect(open(header).defaultPrevented).toBe(true);
  });

  it("preserves application-owned menus", () => {
    const row = document.createElement("div");
    document.body.append(row);
    const handler = vi.fn((event: Event) => event.preventDefault());
    row.addEventListener("contextmenu", handler);
    expect(open(row).defaultPrevented).toBe(true);
    expect(handler).toHaveBeenCalledOnce();
    expect(menu()).toBeNull();
  });

  it("dismisses on Escape, replacement, owner removal, and presentation changes", async () => {
    open(bubble("one"));
    const first = menu();
    open(bubble("two"));
    expect(first?.isConnected).toBe(false);
    await new Promise((resolve) => setTimeout(resolve, 10));
    document.dispatchEvent(
      new KeyboardEvent("keydown", {
        key: "Escape",
        bubbles: true,
        cancelable: true,
      }),
    );
    expect(menu()).toBeNull();
    open(bubble("one"));
    document.dispatchEvent(new Event(PRESENTATION_CHANGED));
    expect(menu()).toBeNull();
    open(bubble("one"));
    chat.remove();
    expect(menu()).toBeNull();
  });

  it("fits menus inside the window, not the panel that owns them", () => {
    const panel = document.createElement("jt-right-panel");
    document.body.append(panel);
    panel.append(chat);
    vi.spyOn(panel, "getBoundingClientRect").mockReturnValue(
      new DOMRect(600, 12, 400, 700),
    );
    const measure = Element.prototype.getBoundingClientRect;
    vi.spyOn(Element.prototype, "getBoundingClientRect").mockImplementation(
      function (this: Element) {
        return this.classList.contains("chat-reply-context-menu")
          ? new DOMRect(0, 0, 180, 100)
          : measure.call(this);
      },
    );
    open(bubble("one"), 610, 699);
    expect(menu()?.style.left).toBe("610px");
    expect(menu()?.style.top).toBe("660px");
    open(bubble("one"), 1000, 100);
    expect(menu()?.style.left).toBe(`${window.innerWidth - 180 - 8}px`);
  });

  it("keeps content menus in a native dialog's top layer", () => {
    const dialog = document.createElement("dialog");
    dialog.open = true;
    document.body.append(dialog);
    dialog.append(chat);
    open(bubble("one"));
    expect(menu()?.parentElement).toBe(dialog);
  });

  it("opens and copies the clicked web link without using message actions or navigating the HUD", async () => {
    const a = document.createElement("a");
    a.href = "https://example.com/report";
    a.textContent = "report";
    bubble("one").append(a);
    expect(open(a).defaultPrevented).toBe(true);
    await vi.waitFor(() =>
      expect(menu()?.classList.contains("native-link-menu")).toBe(true),
    );
    expect(action("Copy as Markdown")).toBeUndefined();
    menu()!.querySelector<HTMLButtonElement>('[data-shortcut="c"]')!.click();
    await vi.waitFor(() =>
      expect(writeText).toHaveBeenLastCalledWith("https://example.com/report"),
    );
    open(a);
    await vi.waitFor(() => expect(menu()).not.toBeNull());
    document.dispatchEvent(
      new KeyboardEvent("keydown", {
        key: "b",
        code: "KeyB",
        bubbles: true,
        cancelable: true,
      }),
    );
    expect(openExternal).toHaveBeenCalledWith({
      type: "open-link",
      url: "https://example.com/report",
      target: "external",
    });
    expect(menu()).toBeNull();
  });

  it("discards a link-menu request if presentation changes before its import completes", async () => {
    const a = document.createElement("a");
    a.href = "https://example.com";
    document.body.append(a);
    open(a);
    document.dispatchEvent(new Event(PRESENTATION_CHANGED));
    await new Promise((resolve) => setTimeout(resolve, 20));
    expect(menu()).toBeNull();
  });

  const appendLink = (
    href: string,
    attributes: Record<string, string> = {},
  ) => {
    const anchor = document.createElement("a");
    anchor.href = href;
    anchor.textContent = href;
    for (const [name, value] of Object.entries(attributes)) {
      anchor.setAttribute(name, value);
    }
    document.body.append(anchor);
    return anchor;
  };
  const clickWithoutNavigation = (
    anchor: HTMLAnchorElement,
    init: MouseEventInit = {},
  ) => {
    let defaultPrevented: boolean | undefined;
    const preventNavigation = (event: MouseEvent) => {
      defaultPrevented = event.defaultPrevented;
      event.preventDefault();
    };
    // Observe after the link router, then suppress the test document's default navigation.
    window.addEventListener("click", preventNavigation, { once: true });
    try {
      anchor.dispatchEvent(
        new MouseEvent("click", {
          bubbles: true,
          cancelable: true,
          composed: true,
          button: 0,
          ...init,
        }),
      );
      return defaultPrevented;
    } finally {
      window.removeEventListener("click", preventNavigation);
    }
  };

  it("preserves link handlers that cancel a click", () => {
    const anchor = appendLink("mailto:hello@example.com");
    anchor.addEventListener("click", (event) => event.preventDefault());
    expect(clickWithoutNavigation(anchor)).toBe(true);
    expect(openExternal).not.toHaveBeenCalled();
  });

  it("leaves web, modified, local, file, download, and untrusted clicks to the shell", () => {
    const links = [
      appendLink("https://example.com/report"),
      appendLink(`${location.origin}/usage`),
      appendLink("https://example.com/file", { "data-file-path": "README.md" }),
      appendLink("https://example.com/archive.zip", {
        download: "archive.zip",
      }),
      appendLink("mailto:hello@example.com"),
    ];
    for (const anchor of links) {
      expect(clickWithoutNavigation(anchor)).toBe(false);
    }
    expect(
      clickWithoutNavigation(appendLink("https://example.com/modified"), {
        metaKey: true,
      }),
    ).toBe(false);
    expect(openExternal).not.toHaveBeenCalled();
  });
});

it("retains optional reply, rewind confirmation, and fork behavior without wiring unavailable operations", async () => {
  const target = bubble("one");
  target.dataset.entryId = "entry-1";
  Object.assign(target, {
    messageActions: {
      copyMarkdown: "**first**",
      replyTarget: { messageId: "one", text: "first" },
    },
  });
  const reply = vi.fn(),
    rewind = vi.fn(() => true),
    fork = vi.fn(),
    focus = vi.fn();
  const props: TranscriptInteractionProps = {
    paneId: "capabilities",
    onSetReply: reply,
    onRewindMessage: rewind,
    onForkMessage: fork,
    onFocusComposer: focus,
  };
  target.addEventListener("contextmenu", (event) =>
    handleTranscriptContextMenu(event, props),
  );
  open(target);
  action("Reply").click();
  expect(reply).toHaveBeenCalledWith({ messageId: "one", text: "first" });
  props.runWorking = true;
  open(target);
  expect(action("Rewind to here").disabled).toBe(true);
  expect(action("Fork from here").disabled).toBe(true);
  props.runWorking = false;
  open(target);
  action("Rewind to here").click();
  expect(rewind).not.toHaveBeenCalled();
  document
    .querySelector<HTMLButtonElement>(".chat-confirm-popover__yes")!
    .click();
  await vi.waitFor(() => expect(rewind).toHaveBeenCalledWith("entry-1"));
  open(target);
  action("Fork from here").click();
  expect(fork).toHaveBeenCalledWith("entry-1");
});

it("retains attachment copy resolution without using temporary playback URLs", async () => {
  bubble("one").innerHTML =
    '<div class="chat-assistant-attachment-card"><span class="chat-assistant-attachment-card__title">report.pdf</span><a class="chat-assistant-attachment-card__download" href="https://example.com/file">Download</a><video src="blob:temporary"></video></div>';
  open(bubble("one").querySelector("span")!);
  action("Copy link").click();
  await vi.waitFor(() =>
    expect(writeText).toHaveBeenLastCalledWith("https://example.com/file"),
  );
  bubble("one").querySelector("a")!.setAttribute("aria-disabled", "true");
  open(bubble("one").querySelector("span")!);
  action("Copy file name").click();
  await vi.waitFor(() =>
    expect(writeText).toHaveBeenLastCalledWith("report.pdf"),
  );
});

it("retains the inline-link capability for a future browser connection", () => {
  const anchor = document.createElement("a");
  document.body.append(anchor);
  const inline = vi.fn();
  const result = mountLinkMenu({
    anchor,
    url: new URL("https://example.com"),
    x: 0,
    y: 0,
    close: (current) => current.remove(),
    openExternal: vi.fn(),
    openInline: inline,
  })!;
  result.element
    .querySelector<HTMLButtonElement>('[data-shortcut="s"]')!
    .click();
  expect(inline).toHaveBeenCalledOnce();
  expect(result.element.isConnected).toBe(false);
});

describe("menu focus on open", () => {
  const press = (key: string, target: EventTarget = document) =>
    target.dispatchEvent(
      new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true }),
    );
  const point = () =>
    document.dispatchEvent(new MouseEvent("pointerdown", { bubbles: true }));
  const mountMenu = async () => {
    const element = document.createElement("jt-menu") as JtMenu;
    element.items = [
      { kind: "title", label: "Voice" },
      { kind: "item", id: "talk", label: "Push to Talk" },
      { kind: "separator" },
      { kind: "item", id: "call", label: "Call" },
    ];
    document.body.append(element);
    await element.updateComplete;
    await new Promise((resolve) => setTimeout(resolve, 0));
    return element;
  };
  const items = (root: ParentNode) => [
    ...root.querySelectorAll<HTMLElement>('[role="menuitem"]'),
  ];

  it("focuses the menu itself when opened with the pointer, and an item only from the keyboard", async () => {
    press("Tab");
    point();
    const pointerMenu = await mountMenu();
    expect(document.activeElement).toBe(
      pointerMenu.querySelector('[role="menu"]'),
    );
    press("ArrowUp");
    expect(document.activeElement).toBe(items(pointerMenu).at(-1));
    pointerMenu.remove();

    point();
    const again = await mountMenu();
    press("ArrowDown");
    expect(document.activeElement).toBe(items(again)[0]);
    again.remove();

    press("Enter");
    const keyboardMenu = await mountMenu();
    expect(document.activeElement).toBe(items(keyboardMenu)[0]);
  });

  it("applies the same rule to message and link menus", async () => {
    open(bubble("one"));
    expect(document.activeElement).toBe(menu());

    const a = document.createElement("a");
    a.href = "https://example.com/report";
    bubble("one").append(a);
    open(a);
    await vi.waitFor(() =>
      expect(menu()?.classList.contains("native-link-menu")).toBe(true),
    );
    expect(document.activeElement).toBe(menu());
    press("ArrowUp");
    expect(document.activeElement).toBe(items(menu()!).at(-1));

    press("Escape");
    open(bubble("one"));
    expect(document.activeElement).toBe(
      items(menu()!).find((item) => !(item as HTMLButtonElement).disabled),
    );
  });

  it.each([
    ["ArrowDown", "Reply", "Copy as Markdown"],
    ["ArrowUp", "Copy as Markdown", "Reply"],
  ])("navigates a pointer-opened message menu with %s, skipping disabled actions", async (key, first, next) => {
    const target = bubble("one");
    target.dataset.entryId = "entry-1";
    Object.assign(target, {
      messageActions: {
        copyMarkdown: "**first**",
        replyTarget: { messageId: "one", text: "first" },
      },
    });
    const reply = vi.fn();
    target.addEventListener("contextmenu", (event) =>
      handleTranscriptContextMenu(event, {
        paneId: "navigation",
        runWorking: true,
        onSetReply: reply,
        onRewindMessage: vi.fn(),
        onForkMessage: vi.fn(),
      }),
    );
    point();
    open(target);
    expect(document.activeElement).toBe(menu());
    await new Promise((resolve) => setTimeout(resolve, 0));

    press(key, document.activeElement!);
    expect(document.activeElement).toBe(action(first));
    press(key, document.activeElement!);
    expect(document.activeElement).toBe(action(next));
    press(key, document.activeElement!);
    expect(document.activeElement).toBe(action(first));

    const outside = document.createElement("button");
    document.body.append(outside);
    outside.focus();
    expect(press(key, outside)).toBe(true);
    expect(document.activeElement).toBe(outside);

    action("Reply").click();
    expect(reply).toHaveBeenCalledWith({ messageId: "one", text: "first" });
    expect(menu()).toBeNull();
  });
});
