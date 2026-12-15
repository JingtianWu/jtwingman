import { fromMarkdown, type Extension, type Handle } from "mdast-util-from-markdown";
import { gfmTableFromMarkdown } from "mdast-util-gfm-table";
import { gfmTable } from "micromark-extension-gfm-table";

const DISABLE_HTML_MARKDOWN = {
  disable: { null: ["htmlFlow", "htmlText"] },
};

function expectDefined<T>(value: T | null | undefined, context: string): T {
  if (value === null || value === undefined) {
    throw new Error("expected " + context + " to be defined");
  }
  return value;
}

type PositionedNode = {
  type?: string;
  position?: { start?: { offset?: number }; end?: { offset?: number } };
  children?: PositionedNode[];
};

export type MarkdownCodeRegion = {
  start: number;
  end: number;
  block: boolean;
  source?: MarkdownInlineSource;
};

type MarkdownInlineSource = {
  prefix: { start: number; end: number; text: string; ownerStart: number };
  value: string;
  offsets: number[];
};

type MarkdownOwnershipOptions = {
  includeSource?: boolean;
  includeText?: boolean;
  syntax?: "commonmark" | "gfm";
};

function captureInlineSources(text: string, sources: Map<number, MarkdownInlineSource>): Extension {
  const observe: Handle = function (token) {
    const start = this.stack.findLast((entry) => entry.type === "inlineCode")?.position?.start
      .offset;
    if (start === undefined) {
      return;
    }
    let source = sources.get(start);
    if (!source) {
      const inlineBlock = this.stack.findLast(
        (entry) => entry.type === "paragraph" || entry.type === "heading",
      );
      const begin = inlineBlock?.children[0]?.position?.start.offset;
      const containers = this.stack.filter(
        (entry) => entry.type === "listItem" || entry.type === "blockquote",
      );
      const prefixEnd = begin !== undefined && containers.length ? begin : start;
      const prefixStart = containers.length
        ? Math.max(text.lastIndexOf("\n", prefixEnd - 1), text.lastIndexOf("\r", prefixEnd - 1)) + 1
        : start;
      const prefix = containers
        .map((entry) =>
          text.slice(entry.position?.start.offset, entry.children[0]?.position?.start.offset),
        )
        .join("");
      source = {
        prefix: {
          start: prefixStart,
          end: prefixEnd,
          ownerStart: containers[0]?.position?.start.offset ?? start,
          text:
            prefix +
            (containers.length && inlineBlock?.type === "heading"
              ? text.slice(inlineBlock.position?.start.offset, begin)
              : ""),
        },
        value: "",
        offsets: [],
      };
      sources.set(start, source);
    }
    const value = this.sliceSerialize(token);
    // A tab partly consumed by a container can contribute virtual spaces to the first source unit.
    const extra = value.length - (token.end.offset - token.start.offset);
    for (let cursor = start + source.offsets.length; cursor < token.end.offset; cursor += 1) {
      const consumed = cursor - token.start.offset;
      source.offsets.push(source.value.length + (consumed > 0 ? consumed + extra : 0));
    }
    source.value += value;
  };
  return {
    enter: {
      codeTextData(token) {
        observe.call(this, token);
        // Preserve normal data compilation; the observation only records source/content ownership.
        expectDefined(this.config.enter.data, "Markdown data handler").call(this, token);
      },
      lineEnding: observe,
    },
  };
}

export function parseMarkdownOwnership(text: string, options?: MarkdownOwnershipOptions) {
  if (!text) {
    return { regions: [], codeSpans: [], textSpans: [], retainStart: 0 };
  }
  const sources = new Map<number, MarkdownInlineSource>();
  const tables = options?.syntax !== "commonmark";
  const tree = fromMarkdown(text, {
    extensions: [DISABLE_HTML_MARKDOWN, ...(tables ? [gfmTable()] : [])],
    mdastExtensions: [
      ...(tables ? [gfmTableFromMarkdown()] : []),
      ...(options?.includeSource ? [captureInlineSources(text, sources)] : []),
    ],
  }) as PositionedNode;
  const regions: MarkdownCodeRegion[] = [];
  const textSpans: Array<[number, number]> = [];
  const pending: PositionedNode[] = [tree];
  while (pending.length > 0) {
    const node = expectDefined(pending.pop(), "Markdown ownership node");
    const start = node.position?.start?.offset;
    const end = node.position?.end?.offset;
    if (options?.includeText && node.type === "text" && start !== undefined && end !== undefined) {
      textSpans.push([start, end]);
    }
    if (
      (node.type === "code" || node.type === "inlineCode") &&
      start !== undefined &&
      end !== undefined
    ) {
      const source = sources.get(start);
      if (source) {
        while (source.offsets.length <= end - start) {
          source.offsets.push(source.value.length);
        }
      }
      regions.push({ start, end, block: node.type === "code", ...(source ? { source } : {}) });
    }
    for (const child of node.children?.toReversed() ?? []) {
      pending.push(child);
    }
  }
  regions.sort((left, right) => left.start - right.start);
  return {
    regions,
    codeSpans: regions.map(({ start, end }): [number, number] => [start, end]),
    textSpans,
    retainStart: tree.children?.at(-1)?.position?.start?.offset ?? text.length,
  };
}

/** Returns parser-owned CommonMark/GFM code ranges with block ownership. */
export function findMarkdownCodeRegions(
  text: string,
  options?: MarkdownOwnershipOptions,
): MarkdownCodeRegion[] {
  return /[`~\t]| {4}/u.test(text) ? parseMarkdownOwnership(text, options).regions : [];
}

/** Returns parser-owned CommonMark/GFM code ranges, including their delimiters. */
export function findMarkdownCodeSpans(text: string): Array<[number, number]> {
  // CommonMark code needs a literal delimiter or indentation, even inside containers.
  if (!/[`~\t]| {4}/u.test(text)) {
    return [];
  }
  return parseMarkdownOwnership(text).codeSpans;
}
