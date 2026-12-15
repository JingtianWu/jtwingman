// Links, pictures and files that JT's messages and tool results name, shown as cards under them.
// Links show their title and site with a plain icon: no favicon is fetched, so no site learns what
// the chat shows. Pictures open in JT's image viewer; files show JT's file card and are shown in
// Finder on a click.
import { html, nothing } from "lit";
import { repeat } from "lit/directives/repeat.js";
import { renderCompactAttachmentCard } from "../attachments/attachment-card.ts";
import { resolveAttachmentFileIcon } from "../attachments/attachment-file-icon.ts";
import { showImageViewer } from "../attachments/image-viewer.ts";
import { renderMessageImages, type ShownImage } from "../attachments/sent-attachments.ts";
import { askShellAbout } from "../attachments/stored-attachments.ts";
import { icons } from "../lib/icons.ts";
import { createMarkdownParser } from "../markdown/markdown-parser.ts";
import type { ToolCard } from "./tool-cards.ts";

export type LinkCard = { href: string; title: string; site: string };

const markdownParser = createMarkdownParser();

function siteOf(url: URL): string {
  return url.hostname.replace(/^www\./, "");
}

function linkCard(href: string, title: string | undefined): LinkCard | null {
  try {
    const url = new URL(href);
    if (url.protocol !== "http:" && url.protocol !== "https:") return null;
    const site = siteOf(url);
    return { href: url.href, title: title?.trim() || site, site };
  } catch {
    return null;
  }
}

/// The web links a text names, once each, titled where it gives a title.
export function linksIn(text: string): LinkCard[] {
  const links = new Map<string, LinkCard>();
  const add = (card: LinkCard | null) => {
    if (card && (!links.has(card.href) || links.get(card.href)?.title === card.site)) links.set(card.href, card);
  };
  const tokens = markdownParser.parse(text, {}).flatMap((token) => token.children ?? [token]);
  for (let index = 0; index < tokens.length; index++) {
    const token = tokens[index];
    if (token.type === "link_open") {
      let end = index + 1;
      while (end < tokens.length && tokens[end].type !== "link_close") end++;
      const title = token.markup === "linkify" || token.markup === "autolink"
        ? undefined
        : tokens.slice(index + 1, end).map((child) => child.content).join("");
      add(linkCard(String(token.attrGet("href") ?? ""), title));
      index = end;
    } else if (["code_inline", "code_block", "fence"].includes(token.type)) {
      // Tool output may quote a URL as code rather than as a Markdown link.
      for (const match of markdownParser.linkify.match(token.content) ?? []) {
        add(linkCard(match.url, undefined));
      }
    }
  }
  return [...links.values()];
}

const FILE_PATH = /(["'])(\/[^\r\n]*?)\1|(?:^|[\s("'`])(\/[^\s"'`()<>\[\],;:!?]+)(?=$|[\s)"'`\].,;:!?])/g;

/// The files a text names by their full path, once each.
export function filesIn(text: string): string[] {
  const files = new Set<string>();
  const add = (path: string) => {
    if (path.startsWith("/") && !path.startsWith("//") && !/[\r\n\0]/.test(path)) {
      files.add(path.replace(/:\d{1,6}(?:[-:]\d{1,6})?$/, ""));
    }
  };
  const tokens = markdownParser.parse(text, {}).flatMap((token) => token.children ?? [token]);
  let inLink = false;
  for (const token of tokens) {
    if (token.type === "link_open") {
      let href = String(token.attrGet("href") ?? "");
      try {
        href = decodeURIComponent(href);
      } catch {
        // Malformed percent escapes keep their literal spelling.
      }
      add(href);
      inLink = true;
    } else if (token.type === "link_close") {
      inLink = false;
    } else if (!inLink && token.type === "code_inline" && token.content.startsWith("/")) {
      add(token.content);
    } else if (!inLink && ["text", "code_inline", "code_block", "fence"].includes(token.type)) {
      // Delimited paths can contain spaces and punctuation; bare prose stays conservative.
      for (const match of token.content.matchAll(FILE_PATH)) add(match[2] ?? match[3].replace(/\.+$/, ""));
    }
  }
  return [...files];
}

/// The links a web search found, titled as the search gave them.
function searchResultLinks(card: ToolCard): LinkCard[] {
  if (card.name !== "web_search" || !card.outputText) return [];
  try {
    const results = JSON.parse(card.outputText) as unknown;
    if (!Array.isArray(results)) return [];
    return results.flatMap((result) => {
      if (!result || typeof result !== "object") return [];
      const record = result as Record<string, unknown>;
      const href = typeof record.url === "string" ? record.url : undefined;
      const link = href ? linkCard(href, typeof record.title === "string" ? record.title : undefined) : null;
      return link ? [link] : [];
    });
  } catch {
    return [];
  }
}

/// The files a call names: the path it was given.
export function filesOf(card: ToolCard): string[] {
  const args = card.args && typeof card.args === "object" ? (card.args as Record<string, unknown>) : {};
  const paths = ["path", "file_path"].flatMap((key) => {
    const value = args[key];
    return typeof value === "string" && value.startsWith("/") ? [value] : [];
  });
  return [...new Set(paths)];
}

export function renderLinkCards(links: readonly LinkCard[]) {
  if (links.length === 0) return nothing;
  return html`<div class="chat-link-cards">
    ${repeat(
      links,
      (link) => link.href,
      (link) => html`<a class="chat-link-card" href=${link.href} target="_blank" rel="noopener noreferrer" title=${link.href}>
        <span class="chat-link-card__icon" aria-hidden="true">${icons.globe}</span>
        <span class="chat-link-card__text">
          <span class="chat-link-card__title">${link.title}</span>
          <span class="chat-link-card__site">${link.site}</span>
        </span>
      </a>`,
    )}
  </div>`;
}

export function renderImageCards(images: readonly ShownImage[]) {
  return renderMessageImages(images, (index) => void showImageViewer(images, index));
}

function fileName(path: string): string {
  return path.split("/").filter(Boolean).at(-1) ?? path;
}

export function renderFileCards(paths: readonly string[]) {
  if (paths.length === 0) return nothing;
  return html`<div class="chat-assistant-attachments">
    ${repeat(
      paths,
      (path) => path,
      (path) => {
        const name = fileName(path);
        const family = resolveAttachmentFileIcon(name, undefined).family;
        return renderCompactAttachmentCard({
          kind: family === "audio" ? "audio" : family === "video" ? "video" : family === "image" ? "image" : "document",
          label: name,
          expandLabel: `Show ${name} in Finder`,
          onExpand: () => void askShellAbout("reveal", path),
        });
      },
    )}
  </div>`;
}

/// What a call's result names, as cards: its pictures, the links in it and the files it acted on.
export function renderToolResults(card: ToolCard) {
  const images = card.images.map((src, index) => ({ src, name: `${card.name} image ${index + 1}` }));
  const links = [...searchResultLinks(card), ...(card.name === "web_search" ? [] : linksIn(card.outputText ?? ""))];
  const files = [...new Set([...filesOf(card), ...filesIn(card.outputText ?? "")])];
  if (images.length === 0 && links.length === 0 && files.length === 0) return nothing;
  return html`<div class="chat-tool-results">
    ${renderImageCards(images)} ${renderLinkCards(links)} ${renderFileCards(files)}
  </div>`;
}
