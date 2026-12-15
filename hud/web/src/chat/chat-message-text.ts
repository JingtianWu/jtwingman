import { html } from "lit";
import { AsyncDirective, directive } from "lit/async-directive.js";
import { keyed } from "lit/directives/keyed.js";
import { unsafeHTML } from "lit/directives/unsafe-html.js";
import { detectTextDirection } from "../lib/text-direction.ts";
import type { MarkdownRenderOptions } from "../markdown/markdown-render-options.ts";
import { toSanitizedMarkdownHtml, toStreamingMarkdownParts } from "../markdown/markdown.ts";

class MarkdownPartsDirective extends AsyncDirective {
  private messageKey: string | undefined;
  private source = "";
  private stableHtml = "";
  private fragments: string[] = [];
  private generation = {};

  render(messageKey: string, source: string, [stableHtml, tailHtml]: readonly [string, string]) {
    if (
      this.messageKey !== messageKey ||
      !source.startsWith(this.source) ||
      !stableHtml.startsWith(this.stableHtml)
    ) {
      this.fragments = [];
      this.stableHtml = "";
      this.generation = {};
    }
    if (stableHtml.length > this.stableHtml.length) {
      this.fragments.push(stableHtml.slice(this.stableHtml.length));
    }
    this.messageKey = messageKey;
    this.source = source;
    this.stableHtml = stableHtml;
    // Canonical HTML proves continuity; live DOM also contains the reader's
    // control choices and Markdown enhancements, which must stay on its nodes.
    return keyed(
      this.generation,
      html`${this.fragments.map((fragment) => unsafeHTML(fragment))}${unsafeHTML(tailHtml)}`,
    );
  }
}

const markdownParts = directive(MarkdownPartsDirective);

export function renderMarkdownText(
  markdown: string,
  messageKey: string,
  isStreaming: boolean,
  markdownRenderOptions?: MarkdownRenderOptions,
  streamKey?: string,
) {
  const parts: [string, string] = isStreaming
    ? toStreamingMarkdownParts(markdown, markdownRenderOptions, streamKey)
    : [toSanitizedMarkdownHtml(markdown, markdownRenderOptions), ""];
  const content = markdownParts(messageKey, markdown, parts);
  return {
    parts,
    content: html`
      <div class="chat-text" dir="${detectTextDirection(markdown)}">${content}</div>
    `,
  };
}

export function renderMessageMarkdown(
  markdown: string,
  messageKey: string,
  opts: { role: string; isStreaming: boolean },
  markdownRenderOptions: MarkdownRenderOptions,
) {
  const isAssistant = opts.role === "assistant";
  const { content } = renderMarkdownText(
    markdown,
    messageKey,
    opts.isStreaming,
    markdownRenderOptions,
    isAssistant && opts.isStreaming ? messageKey : undefined,
  );
  return content;
}
