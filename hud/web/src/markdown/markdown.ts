import DOMPurify from "dompurify";
import { renderMarkdownCodeBlock } from "./markdown-code-blocks.ts";
import { createMarkdownParser } from "./markdown-parser.ts";
import {
  normalizeMarkdownRenderOptions,
  type MarkdownRenderEnv,
  type MarkdownRenderOptions,
} from "./markdown-render-options.ts";
import {
  repairStreamingMarkdownTail,
  splitStableStreamingMarkdown,
  streamingMarkdownState,
} from "./markdown-streaming.ts";
import {
  escapeMarkdownHtml,
  isMarkdownBlockArtText,
  normalizeMarkdownLineBreaks,
} from "./markdown-text.ts";

const allowedTags = [
  "a",
  "b",
  "blockquote",
  "br",
  "button",
  "code",
  "del",
  "details",
  "div",
  "em",
  "h1",
  "h2",
  "h3",
  "h4",
  "hr",
  "i",
  "input",
  "li",
  "ol",
  "p",
  "pre",
  "s",
  "span",
  "strong",
  "summary",
  "table",
  "tbody",
  "td",
  "th",
  "thead",
  "tr",
  "ul",
  "img",
];

const allowedAttrs = [
  "checked",
  "class",
  "disabled",
  "href",
  "open",
  "rel",
  "target",
  "tabindex",
  "title",
  "start",
  "src",
  "alt",
  "data-code",
  "data-code-encoding",
  "data-table-interactions",
  "type",
  "aria-expanded",
  "aria-label",
  "aria-pressed",
  "role",
];
const sanitizeOptions = {
  ALLOWED_TAGS: allowedTags,
  ALLOWED_ATTR: allowedAttrs,
  ADD_DATA_URI_TAGS: ["img"],
};

let hooksInstalled = false;
// Set for the duration of one render; the sanitizer hook reads it for images.
let allowRemoteImages = false;
const MARKDOWN_CHAR_LIMIT = 140_000;
const MARKDOWN_PARSE_LIMIT = 40_000;
// Covers several message-heavy sessions during rapid switching. Only inputs
// up to 50k characters enter this 500-entry LRU, keeping memory bounded.
const MARKDOWN_CACHE_LIMIT = 500;
const MARKDOWN_CACHE_MAX_CHARS = 50_000;
const markdownCache = new Map<string, string>();

function getCachedMarkdown(key: string): string | null {
  const cached = markdownCache.get(key);
  if (cached === undefined) {
    return null;
  }
  markdownCache.delete(key);
  markdownCache.set(key, cached);
  return cached;
}

function setCachedMarkdown(key: string, value: string) {
  markdownCache.set(key, value);
  if (markdownCache.size <= MARKDOWN_CACHE_LIMIT) {
    return;
  }
  const oldest = markdownCache.keys().next().value;
  if (oldest) {
    markdownCache.delete(oldest);
  }
}

function installHooks() {
  if (hooksInstalled) {
    return;
  }
  hooksInstalled = true;

  DOMPurify.addHook("afterSanitizeAttributes", (node) => {
    // Inline images stay; remote ones load only in document mode.
    if (node instanceof HTMLImageElement) {
      const src = node.getAttribute("src") ?? "";
      if (!allowRemoteImages && !/^data:image\//i.test(src)) {
        node.replaceWith(document.createTextNode(node.getAttribute("alt") || "image"));
      }
      return;
    }
    if (!(node instanceof HTMLAnchorElement)) {
      return;
    }
    const href = node.getAttribute("href");
    if (!href) {
      return;
    }

    // Block dangerous URL schemes (javascript:, data:, vbscript:, etc.)
    try {
      const url = new URL(href, document.baseURI);
      if (url.protocol !== "http:" && url.protocol !== "https:" && url.protocol !== "mailto:") {
        node.removeAttribute("href");
        return;
      }
    } catch {
      // Relative URLs are fine; malformed absolute URLs with dangerous schemes
      // will fail to parse and keep their href — but DOMPurify already strips
      // javascript: by default. This is defense-in-depth.
    }

    node.setAttribute("rel", "noreferrer noopener");
    node.setAttribute("target", "_blank");
  });
}

type TruncatedText = { text: string; truncated: boolean; total: number };

function truncateText(value: string, max: number): TruncatedText {
  if (value.length <= max) {
    return { text: value, truncated: false, total: value.length };
  }
  return { text: value.slice(0, max), truncated: true, total: value.length };
}

function appendMarkdownTruncationNotice(truncated: TruncatedText): string {
  const notice = truncated.truncated
    ? `\n\n_… truncated: showing first ${truncated.text.length} of ${truncated.total} characters._`
    : "";
  return `${truncated.text}${notice}`;
}

const markdownParser = createMarkdownParser();

function toPlainTextElement(value: string): HTMLDivElement {
  const element = document.createElement("div");
  element.className = "markdown-plain-text";
  element.textContent = normalizeMarkdownLineBreaks(value);
  return element;
}

// Uncached render core shared by the static and streaming paths. The streaming
// tail changes on every delta, so routing it through here (instead of the cached
// wrapper) keeps per-message churn out of the LRU cache.
function renderSanitizedMarkdown(
  renderInput: string,
  renderOptions: MarkdownRenderEnv,
  blockArt?: boolean,
): string {
  installHooks();
  allowRemoteImages = renderOptions.remoteImages;
  const documentMode = renderOptions.mode === "document";
  const truncated = documentMode
    ? { text: renderInput, truncated: false, total: renderInput.length }
    : truncateText(renderInput, MARKDOWN_CHAR_LIMIT);
  const input = appendMarkdownTruncationNotice(truncated);
  if (blockArt ?? isMarkdownBlockArtText(truncated.text)) {
    return DOMPurify.sanitize(
      renderMarkdownCodeBlock(input, "", renderOptions, { blockArt: true }),
      sanitizeOptions,
    );
  }
  if (!documentMode && truncated.text.length > MARKDOWN_PARSE_LIMIT) {
    // Large plain-text replies should stay readable without inheriting the
    // capped code-block chrome, while still preserving whitespace for logs
    // and other structured text that commonly trips the parse guard.
    return DOMPurify.sanitize(toPlainTextElement(input), sanitizeOptions);
  }
  let rendered: string | HTMLDivElement;
  try {
    rendered = markdownParser.render(input, renderOptions);
  } catch (err) {
    // Fall back to escaped plain text when md.render() throws.
    console.warn("[markdown] md.render failed, falling back to plain text:", err);
    rendered = toPlainTextElement(input);
  }
  return DOMPurify.sanitize(rendered, sanitizeOptions);
}

export function toSanitizedMarkdownHtml(
  markdownLocal: string,
  options: MarkdownRenderOptions = {},
): string {
  const renderOptions = normalizeMarkdownRenderOptions(options);
  const renderInput = normalizeMarkdownLineBreaks(markdownLocal);
  if (!renderInput.trim()) {
    return "";
  }
  if (renderInput.length > MARKDOWN_CACHE_MAX_CHARS) {
    return renderSanitizedMarkdown(renderInput, renderOptions);
  }
  const cacheKey = `${markdownRenderKey(renderOptions)}\0${renderInput}`;
  const cached = getCachedMarkdown(cacheKey);
  if (cached !== null) {
    return cached;
  }
  const sanitized = renderSanitizedMarkdown(renderInput, renderOptions);
  setCachedMarkdown(cacheKey, sanitized);
  return sanitized;
}

function markdownRenderKey(options: MarkdownRenderEnv): string {
  return `${options.codeBlockChrome}\0${options.codeBlockInteraction}\0${options.mode}\0${options.remoteImages}\0${options.tableInteractions}`;
}

function normalizeStreamingMarkdownInput(markdownLocal: string, streamKey?: string): string {
  const state = streamingMarkdownState(streamKey);
  const cached = state?.input;
  let normalized: string;
  if (cached && markdownLocal.startsWith(cached.source)) {
    const appended = markdownLocal.slice(cached.source.length);
    const normalizedAppend = normalizeMarkdownLineBreaks(appended);
    normalized =
      cached.source.endsWith("\r") && appended.startsWith("\n")
        ? `${cached.normalized.slice(0, -1)}${normalizedAppend}`
        : `${cached.normalized}${normalizedAppend}`;
  } else {
    normalized = normalizeMarkdownLineBreaks(markdownLocal);
  }
  if (state) {
    state.input =
      markdownLocal.length <= MARKDOWN_CHAR_LIMIT ? { source: markdownLocal, normalized } : undefined;
  }
  return normalized;
}

export function toStreamingMarkdownParts(
  markdownLocal: string,
  options: MarkdownRenderOptions = {},
  streamKey?: string,
): [stableHtml: string, tailHtml: string] {
  const renderOptions = normalizeMarkdownRenderOptions(options);
  const rawInput = normalizeStreamingMarkdownInput(markdownLocal, streamKey);
  if (isMarkdownBlockArtText(rawInput)) {
    return ["", renderSanitizedMarkdown(rawInput, renderOptions)];
  }

  if (!rawInput.trim()) {
    return ["", ""];
  }
  const truncated = truncateText(rawInput, MARKDOWN_CHAR_LIMIT);
  const input = appendMarkdownTruncationNotice(truncated);

  const { boundary, tailRepairStart } = splitStableStreamingMarkdown(
    input,
    streamKey,
    truncated.text.length,
  );
  const stableMarkdown = input.slice(0, boundary);
  const streamingTail = input.slice(boundary);
  const state = streamingMarkdownState(streamKey);
  const previous = state?.rendered;
  const renderKey = markdownRenderKey(renderOptions);
  // Containers and block-art classification can outlive a completed boundary.
  // The message parse guard also keeps applying to the complete prefix.
  const incremental =
    previous?.options === renderKey &&
    stableMarkdown.startsWith(previous.markdown) &&
    (previous.markdown === stableMarkdown ||
      (previous.markdown.endsWith("\n") &&
        !/^(?: {4}| {0,3}[\t>])/mu.test(stableMarkdown) &&
        !/^ {0,3}(?:[-+*]|\d{1,9}[.)])$/mu.test(stableMarkdown) &&
        !stableMarkdown.includes("<") &&
        !isMarkdownBlockArtText(stableMarkdown) &&
        !previous.html.includes('class="markdown-block-art"') &&
        (renderOptions.mode === "document" || boundary <= MARKDOWN_PARSE_LIMIT)));
  let stableHtml = incremental ? previous.html : "";
  const stableAppend = stableMarkdown.slice(incremental ? previous.markdown.length : 0);
  if (stableAppend) {
    // Standalone block art depends on the whole prefix.
    stableHtml =
      stableHtml.length > 0 && isMarkdownBlockArtText(stableAppend)
        ? renderSanitizedMarkdown(stableMarkdown, { ...renderOptions })
        : stableHtml + renderSanitizedMarkdown(stableAppend, { ...renderOptions });
  }
  if (state) {
    state.rendered = { options: renderKey, markdown: stableMarkdown, html: stableHtml };
  }
  if (!streamingTail.trim()) {
    return [stableHtml, ""];
  }
  // The whole input was classified above; an isolated tail is not block art.
  const tailHtml =
    tailRepairStart === null
      ? renderSanitizedMarkdown(
          streamingTail,
          { ...renderOptions, streamingOpenFence: true },
          false,
        )
      : renderSanitizedMarkdown(
          repairStreamingMarkdownTail(streamingTail, tailRepairStart - boundary),
          renderOptions,
          false,
        );
  return [stableHtml, tailHtml];
}

export { escapeMarkdownHtml };
