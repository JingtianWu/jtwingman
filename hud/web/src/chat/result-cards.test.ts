import { afterEach, beforeEach, expect, it, vi } from "vitest";
import "../components/jt-chat";
import type { JtChat } from "../components/jt-chat";
import type { ThreadItem } from "../protocol/v2/ThreadItem";
import type { ThreadVoiceItem } from "../protocol/v2/ThreadVoiceItem";
import { Conversation } from "../state/conversation";
import { filesIn, linksIn } from "./result-cards";

const posted: unknown[] = [];

beforeEach(() => {
  posted.length = 0;
  HTMLDialogElement.prototype.showModal = function () { this.open = true; };
  HTMLDialogElement.prototype.close = function () { this.open = false; };
  Element.prototype.getAnimations = () => [];
  vi.stubGlobal("requestAnimationFrame", () => 0);
  vi.stubGlobal("cancelAnimationFrame", () => {});
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  vi.stubGlobal("IntersectionObserver", class { observe() {} unobserve() {} disconnect() {} });
  vi.stubGlobal("webkit", { messageHandlers: { attachment: { postMessage: async (message: unknown) => { posted.push(message); return { ok: true }; } } } });
});

afterEach(() => {
  document.body.replaceChildren();
  Reflect.deleteProperty(HTMLDialogElement.prototype, "showModal");
  Reflect.deleteProperty(HTMLDialogElement.prototype, "close");
  Reflect.deleteProperty(Element.prototype, "getAnimations");
  vi.unstubAllGlobals();
});

function said(id: string, role: "user" | "assistant", text: string, at: number): ThreadVoiceItem {
  return { id, voiceSessionId: "s", createdAtMs: BigInt(at), type: "transcriptSegment", role, text };
}

function placed(id: string, itemId: string, at: number): ThreadVoiceItem {
  return { id, voiceSessionId: "s", createdAtMs: BigInt(at), type: "bemItemPromoted", turnId: "turn", itemId, presentation: { type: "wholeItem" } };
}

async function chatWith(records: ThreadVoiceItem[], items: ThreadItem[] = []): Promise<JtChat> {
  const conversation = new Conversation(() => {});
  for (const record of records) {
    conversation.apply({ method: "thread/voice/item/completed", params: { threadId: "t", item: record } });
  }
  for (const item of items) {
    conversation.apply({ method: "item/completed", params: { threadId: "t", turnId: "turn", item, completedAtMs: 0 } });
  }
  const chat = document.createElement("jt-chat") as JtChat;
  chat.rows = conversation.rows();
  document.body.append(chat);
  await chat.updateComplete;
  return chat;
}

async function open(chat: JtChat, id: string): Promise<Element> {
  const row = chat.querySelector(`[data-tool-call="${id}"]`)!;
  row.querySelector<HTMLButtonElement>(".chat-tool-row")!.click();
  await chat.updateComplete;
  return row.querySelector(".chat-tool-msg-body")!;
}

const cardsIn = (root: ParentNode) =>
  [...root.querySelectorAll<HTMLAnchorElement>(".chat-link-card")].map((card) => ({
    href: card.getAttribute("href"),
    title: card.querySelector(".chat-link-card__title")?.textContent,
    site: card.querySelector(".chat-link-card__site")?.textContent,
    target: card.getAttribute("target"),
    rel: card.getAttribute("rel"),
  }));

it("finds each web link a text names once, titled where the text titles it", () => {
  expect(linksIn("See [the docs](https://www.example.com/docs) and https://news.example.org/a, then https://www.example.com/docs.")).toEqual([
    { href: "https://www.example.com/docs", title: "the docs", site: "example.com" },
    { href: "https://news.example.org/a", title: "news.example.org", site: "news.example.org" },
  ]);
  expect(linksIn("![chart](https://example.com/chart.png) javascript:alert(1)")).toEqual([]);
});

it("shows the links in JT's words as cards with title and site, and fetches no favicon", async () => {
  const chat = await chatWith([said("a", "assistant", "Here it is: [Weather today](https://weather.example.com/today).", 1000)]);
  expect(cardsIn(chat)).toEqual([
    { href: "https://weather.example.com/today", title: "Weather today", site: "weather.example.com", target: "_blank", rel: "noopener noreferrer" },
  ]);
  // A plain icon only: no picture is loaded from anywhere for a link.
  expect(chat.querySelector(".chat-link-card img")).toBeNull();
  expect(chat.innerHTML).not.toContain("favicon");
});

it("shows the links a tool result names, and a web search's results with their titles", async () => {
  const chat = await chatWith([placed("p1", "fetch-1", 1000), said("x", "user", "and search", 1500), placed("p2", "search-1", 2000)], [
    { type: "toolCall", id: "fetch-1", namespace: null, tool: "browser_action", arguments: { action: "open" }, status: "completed", result: "Opened https://docs.example.com/start", success: true, error: null, durationMs: 5 },
    { type: "webSearch", id: "search-1", query: "jt", action: null, results: [{ url: "https://a.example.com/x", title: "Result A" }] },
  ]);
  expect(cardsIn(await open(chat, "fetch-1")).map((card) => [card.title, card.site])).toEqual([["docs.example.com", "docs.example.com"]]);
  expect(cardsIn(await open(chat, "search-1")).map((card) => [card.title, card.site])).toEqual([["Result A", "a.example.com"]]);
});

it("shows a picture a tool gave back, opening in JT's image viewer", async () => {
  const picture = "data:image/png;base64,iVBORw0KGgo=";
  const chat = await chatWith([placed("p1", "read-1", 1000)], [
    { type: "toolCall", id: "read-1", namespace: null, tool: "read_file", arguments: { file_path: "/Users/me/photo.png" }, status: "completed", result: [{ type: "image", url: picture }], success: true, error: null, durationMs: 5 },
  ]);
  const body = await open(chat, "read-1");
  const image = body.querySelector<HTMLImageElement>(".chat-message-images img")!;
  expect(image.getAttribute("src")).toBe(picture);
  body.querySelector<HTMLButtonElement>(".chat-message-image-button")!.click();
  await vi.waitFor(() => expect(document.querySelector("jt-image-viewer")).not.toBeNull());
});

it("opens a picture in JT's words in the image viewer", async () => {
  const picture = "data:image/png;base64,iVBORw0KGgo=";
  const chat = await chatWith([said("a", "assistant", `The chart: ![Sales](${picture})`, 1000)]);
  const image = chat.querySelector<HTMLImageElement>(".chat-group.assistant .chat-text img")!;
  expect(image.getAttribute("src")).toBe(picture);
  image.click();
  await vi.waitFor(() => expect(document.querySelector("jt-image-viewer")).not.toBeNull());
});

it("shows the files a call and JT's words name as file cards, shown in Finder on a click", async () => {
  expect(filesIn("Saved to /Users/me/report.pdf, see https://example.com/a.pdf too.")).toEqual(["/Users/me/report.pdf"]);
  const chat = await chatWith([placed("p1", "open-1", 1000), said("a", "assistant", "I opened /Users/me/report.pdf.", 2000)], [
    { type: "toolCall", id: "open-1", namespace: null, tool: "open_file", arguments: { path: "/Users/me/notes.txt" }, status: "completed", result: "{}", success: true, error: null, durationMs: 5 },
  ]);
  const message = chat.querySelector(".chat-group.assistant")!;
  expect(message.querySelector(".chat-assistant-attachment-card")?.getAttribute("title")).toBe("report.pdf");
  const body = await open(chat, "open-1");
  const card = body.querySelector(".chat-tool-results .chat-assistant-attachment-card")!;
  expect(card.getAttribute("title")).toBe("notes.txt");
  card.querySelector<HTMLButtonElement>(".chat-attachment-file__open")!.click();
  expect(posted).toEqual([{ type: "reveal", path: "/Users/me/notes.txt" }]);
});

it("keeps Markdown link destinations and labels intact in the cards", async () => {
  const chat = await chatWith([said("a", "assistant", [
    '[Article](https://example.com/wiki/Example_(topic) "Read this")',
    '[Reference][docs]',
    '',
    '[docs]: https://example.com/docs?q=one&lang=en',
    '',
    'www.example.org and https://example.net/wiki/Example_(topic).',
  ].join("\n"), 1000)]);
  expect(cardsIn(chat).map(({ href, title }) => [href, title])).toEqual([
    ["https://example.com/wiki/Example_(topic)", "Article"],
    ["https://example.com/docs?q=one&lang=en", "Reference"],
    ["http://www.example.org/", "example.org"],
    ["https://example.net/wiki/Example_(topic)", "example.net"],
  ]);
});

it("keeps every distinct link and file available when a result names more than six", async () => {
  const results = Array.from({ length: 7 }, (_, i) => ({ url: `https://example.com/${i}`, title: `Result ${i}` }));
  const paths = Array.from({ length: 7 }, (_, i) => `/Users/me/report-${i}.pdf`);
  const chat = await chatWith([
    placed("p1", "search-1", 1000),
    said("a", "assistant", `${results.map(({ url }) => url).join("\n")}\n${paths.join("\n")}`, 2000),
  ], [{ type: "webSearch", id: "search-1", query: "reports", action: null, results }]);
  expect(cardsIn(chat.querySelector(".chat-group.assistant")!).map(({ href }) => href)).toEqual(results.map(({ url }) => url));
  expect(cardsIn(await open(chat, "search-1")).map(({ href }) => href)).toEqual(results.map(({ url }) => url));
  expect(chat.querySelectorAll(".chat-group.assistant .chat-assistant-attachment-card")).toHaveLength(7);
});

it("reveals the full file path from inline code and authored Markdown links", async () => {
  const chat = await chatWith([said("a", "assistant", [
    "Saved `/Users/me/My Reports/report (final).pdf`.",
    "[Download](/Users/me/My%20Reports/export.pdf)",
    "[Readme](/Users/me/README)",
    "Also read /etc/hosts.",
  ].join("\n"), 1000)]);
  const buttons = chat.querySelectorAll<HTMLButtonElement>(".chat-assistant-attachment-card .chat-attachment-file__open");
  expect(buttons).toHaveLength(4);
  for (const button of buttons) button.click();
  expect(posted).toEqual([
    { type: "reveal", path: "/Users/me/My Reports/report (final).pdf" },
    { type: "reveal", path: "/Users/me/My Reports/export.pdf" },
    { type: "reveal", path: "/Users/me/README" },
    { type: "reveal", path: "/etc/hosts" },
  ]);
});

it("uses an authored title even when the same URL appeared bare first", () => {
  expect(linksIn("https://example.com/docs then [Docs](https://example.com/docs)")).toEqual([
    { href: "https://example.com/docs", title: "Docs", site: "example.com" },
  ]);
});

it("shows files named only in a tool result and deduplicates them against its arguments", async () => {
  const chat = await chatWith([placed("p1", "file-1", 1000)], [
    { type: "toolCall", id: "file-1", namespace: null, tool: "read_file", arguments: { file_path: "/Users/me/notes.txt" }, status: "completed", result: 'Read /Users/me/notes.txt; saved {"path":"/Users/me/My Reports/export.pdf"}', success: true, error: null, durationMs: 5 },
  ]);
  const body = await open(chat, "file-1");
  const buttons = body.querySelectorAll<HTMLButtonElement>(".chat-assistant-attachment-card .chat-attachment-file__open");
  expect(buttons).toHaveLength(2);
  for (const button of buttons) button.click();
  expect(posted).toEqual([
    { type: "reveal", path: "/Users/me/notes.txt" },
    { type: "reveal", path: "/Users/me/My Reports/export.pdf" },
  ]);
});

it("opens a linked inline picture in the viewer without following its enclosing link", async () => {
  const picture = "data:image/png;base64,iVBORw0KGgo=";
  const chat = await chatWith([said("a", "assistant", `[![Sales](${picture})](https://example.com/chart)`, 1000)]);
  const image = chat.querySelector<HTMLImageElement>(".chat-text img")!;
  const click = new MouseEvent("click", { bubbles: true, cancelable: true });
  image.dispatchEvent(click);
  expect(click.defaultPrevented).toBe(true);
  await vi.waitFor(() => expect(document.querySelector("jt-image-viewer")).not.toBeNull());
});
