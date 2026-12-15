import MarkdownIt, { type MarkdownIt as MarkdownItParser, type Token } from "markdown-it";
import markdownItCjkFriendly from "markdown-it-cjk-friendly";
import markdownItTaskLists from "markdown-it-task-lists";
import { markdownCodeBlockCopyText, renderMarkdownCodeBlock } from "./markdown-code-blocks.ts";
import { installMarkdownDetails } from "./markdown-details.ts";
import type { MarkdownRenderEnv } from "./markdown-render-options.ts";
import { installMarkdownTables } from "./markdown-tables.ts";
import { escapeMarkdownHtml } from "./markdown-text.ts";

const DISALLOWED_LINK_SCHEME_RE = /^(?!(?:https?|mailto):)[a-z][a-z0-9+.-]*:/i;
// CJK character ranges for URL boundary detection (RFC 3986: CJK is not valid in raw URLs).
// CJK Unified Ideographs, CJK Symbols/Punctuation, Fullwidth Forms, Hiragana, Katakana,
// Hangul Syllables, and CJK Compatibility Ideographs.
const CJK_RE = new RegExp(
  "[\\u2E80-\\u2FFF\\u3000-\\u303F\\u3040-\\u309F\\u30A0-\\u30FF\\u3400-\\u4DBF\\u4E00-\\u9FFF\\uAC00-\\uD7AF\\uF900-\\uFAFF\\uFF01-\\uFF60]",
);

// Marks anchors whose visible text is the URL itself, which CSS may break at
// any character. Authored labels keep normal word wrapping.
const BARE_URL_CLASS = "markdown-bare-url";

function renderRawMarkdownHtml(tokens: readonly Token[], index: number, block: boolean): string {
  const token = tokens[index];
  if (!token) {
    return "";
  }
  const content = token.content;
  if (/^<br\s*\/?>$/iu.test(content.trim())) {
    return block ? "<br>\n" : "<br>";
  }
  return escapeMarkdownHtml(content) + (block ? "\n" : "");
}

function parseWebLinkHref(href: string): URL | null {
  let url: URL;
  try {
    url = new URL(href);
  } catch {
    // Relative and malformed hrefs are not web destinations at this stage.
    return null;
  }
  return url.protocol === "https:" || url.protocol === "http:" ? url : null;
}

export function createMarkdownParser(): MarkdownItParser {
  const markdownParser = new MarkdownIt({
    html: true, // Enable HTML recognition so html_block/html_inline overrides can escape it
    breaks: true,
    linkify: true,
  });
  markdownParser.use(markdownItCjkFriendly);

  // Enable GFM strikethrough (~~text~~).
  // markdown-it uses <s> tags; we added "s" to the sanitizer allowlist.
  markdownParser.enable("strikethrough");
  installMarkdownDetails(markdownParser);
  installMarkdownTables(markdownParser);

  // Disable fuzzy link detection to prevent bare filenames like "README.md"
  // from being auto-linked as "http://README.md". URLs with explicit protocol
  // (https://...) and emails are still linkified.
  markdownParser.linkify.set({ fuzzyLink: false });

  // Re-enable www. prefix detection per GFM spec: bare URLs without protocol
  // must start with "www." to be auto-linked. This avoids false positives on
  // filenames while preserving expected behavior for "www.example.com".
  // GFM spec: valid domain = alphanumeric/underscore/hyphen segments separated
  // by periods, at least one period, no underscores in last two segments.
  markdownParser.linkify.add("www", {
    validate(text, pos) {
      const tail = text.slice(pos);
      // Match: . followed by domain and optional path.
      // Stops at whitespace, < (HTML tag boundary), or CJK characters (RFC 3986:
      // raw CJK is not valid in URLs; percent-encoded CJK like %E4%BD%A0 is fine).
      const match = tail.match(
        /^\.(?:[a-zA-Z0-9-]+\.?)+[^\s<⺀-⿿　-〿぀-ゟ゠-ヿ㐀-䶿一-鿿가-힯豈-﫿！-｠]*/,
      );
      if (!match) {
        return 0;
      }
      let length = match[0].length;

      // Strip trailing punctuation per GFM extended autolink spec.
      // GFM says: ?, !, ., ,, :, *, _, ~ are not part of the autolink if trailing.

      // Balance checking config: closeChar -> openChar mapping.
      // Strip trailing close chars only when unbalanced (more closes than opens).
      // For self-matching pairs like "", open === close (strip if odd count).
      const balancePairs: Record<string, string> = {
        ")": "(",
        "]": "[",
        "}": "{",
        '"': '"',
        "'": "'",
      };

      // Pre-count balanced pairs to avoid O(n²) rescans.
      // balance[closeChar] = count(open) - count(close), negative means unbalanced
      const balance: Record<string, number> = {};
      for (const [close, open] of Object.entries(balancePairs)) {
        balance[close] = 0;
        for (let index = 0; index < length; index++) {
          const character = tail.charAt(index);
          if (open === close) {
            // Self-matching pair (e.g., "") — toggle between 0 and 1
            if (character === open) {
              balance[close] = balance[close] === 0 ? 1 : 0;
            }
          } else if (character === open) {
            balance[close] = (balance[close] ?? 0) + 1;
          } else if (character === close) {
            balance[close] = (balance[close] ?? 0) - 1;
          }
        }
      }

      while (length > 0) {
        const character = tail.charAt(length - 1);
        // GFM trailing punctuation: ?, !, ., ,, :, *, _, ~ stripped unconditionally.
        if (/[?!.,:*_~]/.test(character)) {
          length--;
          continue;
        }
        // A trailing &entity; sequence is not part of the link: strip it.
        if (character === ";") {
          // Backward scan to find & (O(n) total, avoids string allocation)
          let index = length - 2;
          while (index >= 0 && /[a-zA-Z0-9]/.test(tail.charAt(index))) {
            index--;
          }
          // index < length - 2 ensures at least one alphanumeric between & and ;
          if (index >= 0 && tail.charAt(index) === "&" && index < length - 2) {
            length = index;
            continue;
          }
          // Not an entity reference, stop stripping
          break;
        }
        // Handle balanced pairs — only strip close char if unbalanced.
        const open = balancePairs[character];
        if (open !== undefined) {
          if (open === character) {
            if ((balance[character] ?? 0) !== 0) {
              balance[character] = 0;
              length--;
              continue;
            }
          } else if ((balance[character] ?? 0) < 0) {
            balance[character] = (balance[character] ?? 0) + 1;
            length--;
            continue;
          }
        }
        break;
      }
      return length;
    },
    normalize(match) {
      match.url = "http://" + match.url;
    },
  });

  // Keep label tokens for invalid destinations; the rule below removes only the
  // link wrapper so rejected Markdown stays readable without a false affordance.
  markdownParser.validateLink = () => true;

  markdownParser.core.ruler.after("linkify", "disallowed-link-schemes", (state) => {
    for (const blockToken of state.tokens) {
      const children = blockToken.children;
      if (blockToken.type !== "inline" || !children) {
        continue;
      }
      let hideClose = false;
      for (const token of children) {
        if (
          token.type === "link_open" &&
          DISALLOWED_LINK_SCHEME_RE.test(String(token.attrGet("href") ?? ""))
        ) {
          token.hidden = true;
          hideClose = true;
        } else if (token.type === "link_close" && hideClose) {
          token.hidden = true;
          hideClose = false;
        }
      }
    }
  });

  // Trim trailing CJK characters from auto-linked URLs (RFC 3986: raw CJK is
  // not valid in URLs). markdown-it's built-in linkify for https:// URLs may
  // swallow adjacent CJK text into the URL. This core rule runs after linkify
  // and splits the CJK suffix back into a plain text token.
  markdownParser.core.ruler.after("linkify", "linkify-cjk-trim", (state) => {
    for (const blockToken of state.tokens) {
      if (blockToken.type !== "inline" || !blockToken.children) {
        continue;
      }
      const children = blockToken.children;
      for (let index = children.length - 1; index >= 0; index--) {
        const token = children[index];
        if (!token || token.type !== "link_open") {
          continue;
        }
        // Only trim linkify-generated autolinks, not explicit markdown links
        // where CJK in display text is intentional and href must not be rewritten.
        if (token.markup !== "linkify") {
          continue;
        }
        // Use the display text to find CJK boundary (href may be percent-encoded)
        const textToken = children[index + 1];
        if (!textToken || textToken.type !== "text") {
          continue;
        }
        const displayText = textToken.content;
        // Scan backward to find trailing CJK suffix only.
        // Middle CJK must be preserved (e.g. https://example.com/你/test stays intact);
        // only strip a contiguous CJK tail adjacent to non-URL text.
        let cjkIndex = displayText.length;
        while (cjkIndex > 0 && CJK_RE.test(displayText.charAt(cjkIndex - 1))) {
          cjkIndex--;
        }
        if (cjkIndex <= 0 || cjkIndex === displayText.length) {
          continue;
        }
        // Split: URL part and CJK tail from display text
        const trimmedDisplay = displayText.slice(0, cjkIndex);
        const cjkTail = displayText.slice(cjkIndex);
        // Rebuild href by preserving the scheme prefix that linkify added but
        // display text omits (e.g. "mailto:" for emails, "http://" for www links).
        const href = String(token.attrGet("href") ?? "");
        const prefixLength = href.indexOf(displayText);
        const hrefPrefix = prefixLength > 0 ? href.slice(0, prefixLength) : "";
        token.attrSet("href", hrefPrefix + trimmedDisplay);
        textToken.content = trimmedDisplay;
        // Find link_close and insert CJK text after it
        for (let closeIndex = index + 1; closeIndex < children.length; closeIndex++) {
          if (children[closeIndex]?.type === "link_close") {
            const tailToken = new state.Token("text", "", 0);
            tailToken.content = cjkTail;
            children.splice(closeIndex + 1, 0, tailToken);
            break;
          }
        }
      }
    }
  });

  // Classify web anchors for presentation; runs after linkify so bare URLs are
  // already anchors.
  markdownParser.core.ruler.after("linkify", "web-link-classes", (state) => {
    for (const blockToken of state.tokens) {
      if (blockToken.type !== "inline" || !blockToken.children) {
        continue;
      }
      for (const open of blockToken.children) {
        if (open.type !== "link_open") {
          continue;
        }
        const href = String(open.attrGet("href") ?? "");
        const url = href ? parseWebLinkHref(href) : null;
        if (!url) {
          continue;
        }
        if (open.markup === "linkify" || open.markup === "autolink") {
          open.attrJoin("class", BARE_URL_CLASS);
        }
      }
    }
  });

  // Enable GFM task list checkboxes (- [x] / - [ ]).
  // enabled: false keeps checkboxes read-only (disabled="") — task lists in
  // chat messages are display-only, not interactive forms.
  // label: false avoids wrapping item text in <label>, which would break
  // accessibility when the item contains links (MDN warns against anchors inside labels).
  markdownParser.use(markdownItTaskLists, { enabled: false, label: false });

  // The plugin inserts its checkbox as the first inline child. Trust only that
  // generated token so later user-authored HTML remains escaped.
  markdownParser.core.ruler.after("github-task-lists", "task-list-allowlist", (state) => {
    for (const [index, listItem] of state.tokens.entries()) {
      if (listItem.type !== "list_item_open" || listItem.attrGet("class") !== "task-list-item") {
        continue;
      }
      const checkbox = state.tokens[index + 2]?.children?.[0];
      if (checkbox?.type === "html_inline") {
        checkbox.meta = { taskListPlugin: true };
      }
    }
  });

  // Override html_block and html_inline to escape raw HTML.
  // Exception: html_inline tokens marked by a trusted plugin (meta.taskListPlugin)
  // are allowed through — they are generated by our own plugin pipeline, not user input,
  // and DOMPurify provides the final safety net regardless.
  // Renderer rules degrade to empty output on impossible token misses instead of
  // throwing mid-render; markdown input is untrusted and the chat view must not crash.
  markdownParser.renderer.rules.html_block = (tokens, index) =>
    renderRawMarkdownHtml(tokens, index, true);
  markdownParser.renderer.rules.html_inline = (tokens, index) => {
    const token = tokens[index];
    return token?.meta?.taskListPlugin === true
      ? token.content
      : renderRawMarkdownHtml(tokens, index, false);
  };

  // Fenced and indented blocks share one interaction and overflow surface.
  markdownParser.renderer.rules.fence = (tokens, index, _options, env) => {
    const token = tokens[index];
    if (!token) {
      return "";
    }
    // token.info contains the full fence info string (e.g., "json title=foo");
    // extract only the first whitespace-separated token as the language.
    const language = token.info.trim().split(/\s+/)[0] || "";
    // An unfinished fence consumes the remaining input; only container closers can
    // follow it. Invalid fence-looking prose must not de-highlight an earlier block.
    const openFence =
      (env as Partial<MarkdownRenderEnv> | undefined)?.streamingOpenFence === true &&
      tokens.findLastIndex(({ nesting }) => nesting !== -1) === index;
    return renderMarkdownCodeBlock(token.content, language, env, {
      copyText: markdownCodeBlockCopyText(token.content),
      highlight: !openFence,
    });
  };
  // Override indented code blocks (code_block) with the same treatment as fence
  markdownParser.renderer.rules.code_block = (tokens, index, _options, env) => {
    const content = tokens[index]?.content;
    if (content === undefined) {
      return "";
    }
    return renderMarkdownCodeBlock(content, "", env, {
      copyText: markdownCodeBlockCopyText(content),
    });
  };

  return markdownParser;
}
