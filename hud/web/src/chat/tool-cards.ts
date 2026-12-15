import type { ThreadItem } from "../protocol/v2/ThreadItem";

/// A tool call as the chat shows it, from the item that records it.
export type ToolCard = {
  id: string;
  name: string;
  args?: unknown;
  inputText?: string;
  outputText?: string;
  /// Pictures the call gave back, as their URLs.
  images: string[];
  /// The current stream saw the call start and has not seen it or its turn end.
  live: boolean;
  isError?: boolean;
  /// The call ended: its result, or its failure, is in.
  completed: boolean;
  /// What the call's tool reports beyond its result, such as a web search's query.
  detail?: string;
};

export type ToolCardOutcome = "running" | "waiting" | "succeeded" | "failed" | "unknown";

function serializeToolInput(args: unknown): string | undefined {
  if (args === undefined || args === null) {
    return undefined;
  }
  if (typeof args === "string") {
    return args;
  }
  try {
    return JSON.stringify(args, null, 2);
  } catch {
    return Object.prototype.toString.call(args);
  }
}

type Output = { text?: string; images: string[] };

function outputOf(result: Extract<ThreadItem, { type: "toolCall" }>["result"]): Output {
  if (result === null || result === undefined) {
    return { images: [] };
  }
  if (typeof result === "string") {
    return { text: result, images: [] };
  }
  const texts: string[] = [];
  const images: string[] = [];
  for (const block of result) {
    if (block.type === "text") texts.push(block.text);
    else if (block.type === "image") images.push(block.url);
  }
  return { text: texts.length > 0 ? texts.join("\n") : undefined, images };
}

function mcpOutput(content: unknown[]): Output {
  const texts: string[] = [];
  const images: string[] = [];
  for (const entry of content) {
    if (!entry || typeof entry !== "object") continue;
    const block = entry as Record<string, unknown>;
    if (block.type === "text" && typeof block.text === "string") texts.push(block.text);
    if (block.type === "image" && typeof block.data === "string") {
      const mime = typeof block.mimeType === "string" ? block.mimeType : "image/png";
      images.push(`data:${mime};base64,${block.data}`);
    }
  }
  return { text: texts.length > 0 ? texts.join("\n") : undefined, images };
}

/// The card for a tool item, or null for an item that is not a tool call.
export function toolCardFromItem(item: ThreadItem, live = false): ToolCard | null {
  switch (item.type) {
    case "toolCall": {
      const output = outputOf(item.result);
      return {
        id: item.id,
        name: item.tool,
        args: item.arguments,
        inputText: serializeToolInput(item.arguments),
        outputText: output.text ?? (item.error ?? undefined),
        images: output.images,
        live,
        completed: item.status !== "inProgress",
        isError: item.status === "failed" ? true : item.status === "completed" ? false : undefined,
      };
    }
    case "mcpToolCall": {
      const output = item.result ? mcpOutput(item.result.content) : { images: [] };
      return {
        id: item.id,
        name: item.tool,
        args: item.arguments,
        inputText: serializeToolInput(item.arguments),
        outputText: output.text ?? item.error?.message,
        images: output.images,
        live,
        completed: item.status !== "inProgress",
        isError: item.status === "failed" ? true : item.status === "completed" ? false : undefined,
        detail: item.server,
      };
    }
    case "dynamicToolCall": {
      const texts = (item.contentItems ?? []).flatMap((entry) => (entry.type === "inputText" ? [entry.text] : []));
      const images = (item.contentItems ?? []).flatMap((entry) => (entry.type === "inputImage" ? [entry.imageUrl] : []));
      return {
        id: item.id,
        name: item.tool,
        args: item.arguments,
        inputText: serializeToolInput(item.arguments),
        outputText: texts.length > 0 ? texts.join("\n") : undefined,
        images,
        live,
        completed: item.status !== "inProgress",
        isError: item.status === "failed" ? true : item.status === "completed" ? false : undefined,
      };
    }
    case "webSearch":
      return {
        id: item.id,
        name: "web_search",
        args: { query: item.query },
        inputText: serializeToolInput({ query: item.query }),
        outputText: item.results ? serializeToolInput(item.results) : undefined,
        images: [],
        live,
        // Completion carries an action even when structured results are unavailable.
        completed: item.action !== null || item.results !== null,
      };
    case "imageView":
      return {
        id: item.id,
        name: "view_image",
        args: { path: item.path },
        inputText: serializeToolInput({ path: item.path }),
        images: [],
        live,
        completed: true,
      };
    default:
      return null;
  }
}

export function isToolCardError(card: ToolCard): boolean {
  return card.isError === true;
}

/// One outcome per call, read by its row and by every summary that counts it.
export function resolveToolCardOutcome(card: ToolCard, waiting: boolean): ToolCardOutcome {
  if (isToolCardError(card)) {
    return "failed";
  }
  if (!card.completed) {
    return waiting ? "waiting" : card.live ? "running" : "unknown";
  }
  return "succeeded";
}

// ── Display: what the row names ──

const TOOL_TITLES: Record<string, string> = {
  curr_time: "Time",
  open_app: "Open app",
  close_window: "Close window",
  browser_action: "Browser",
  open_file: "Open file",
  read_file: "Read",
  view_image: "View image",
  web_search: "Web Search",
  run: "Web Search",
  delegate: "Hand off work",
  manage_delegation: "Manage task",
  remain_silent: "Stay silent",
  wait_for_user: "Wait for you",
  delegate_to_reasoning: "Think",
};

const DETAIL_KEYS = [
  "command",
  "path",
  "file_path",
  "url",
  "query",
  "instruction",
  "bundle_id",
  "action",
  "delegation_id",
  "id",
  "name",
  "pattern",
];

/// A tool identifier as a readable title.
export function defaultTitle(name: string): string {
  const cleaned = name.replace(/_/g, " ").trim();
  if (!cleaned) {
    return "Tool";
  }
  return cleaned
    .split(/\s+/)
    .map((part) => `${part.at(0)?.toUpperCase() ?? ""}${part.slice(1)}`)
    .join(" ");
}

function shortenHomeInString(input: string): string {
  return input.replace(/^\/(?:Users|home)\/[^/]+(\/|$)/, "~$1");
}

export function resolveToolDisplay(name: string, args: unknown): { label: string; detail?: string } {
  const label = TOOL_TITLES[name] ?? defaultTitle(name);
  if (!args || typeof args !== "object") {
    return { label };
  }
  const record = args as Record<string, unknown>;
  for (const key of DETAIL_KEYS) {
    const value = record[key];
    if (typeof value === "string" && value.trim()) {
      return { label, detail: shortenHomeInString(value.trim()) };
    }
  }
  return { label };
}

// ── View: the kind of call, for verbs and icons ──

export type ToolCallKind = "read" | "search" | "fetch" | "generic";

const READ_TOOL_NAMES = new Set(["read", "read_file", "readfile", "view_image"]);
const SEARCH_TOOL_NAMES = new Set(["grep", "find", "glob", "ls", "list", "web_search", "run"]);
const FETCH_TOOL_NAMES = new Set(["web_fetch", "webfetch", "fetch"]);

export type ToolCallView = { kind: ToolCallKind; target?: string; targetDetail?: string };

function readString(value: unknown): string | undefined {
  return typeof value === "string" && value.trim() ? value : undefined;
}

function splitPathForDisplay(path: string): { base: string; dir?: string } {
  const normalized = path.replace(/\\/g, "/").replace(/\/+$/, "");
  const slash = normalized.lastIndexOf("/");
  if (slash <= 0) {
    return { base: normalized || path };
  }
  return { base: normalized.slice(slash + 1), dir: normalized.slice(0, slash) };
}

export function resolveToolCallView(name: string, args: unknown): ToolCallView {
  const record = args && typeof args === "object" ? (args as Record<string, unknown>) : null;
  const path = readString(record?.path) ?? readString(record?.file_path);
  if (READ_TOOL_NAMES.has(name)) {
    if (!path) return { kind: "generic" };
    const { base, dir } = splitPathForDisplay(path);
    return { kind: "read", target: base, targetDetail: dir ? shortenHomeInString(dir) : undefined };
  }
  if (SEARCH_TOOL_NAMES.has(name)) {
    const pattern = readString(record?.pattern) ?? readString(record?.query);
    if (!pattern && !path) return { kind: "generic" };
    return { kind: "search", target: pattern ?? path, targetDetail: pattern ? path : undefined };
  }
  if (FETCH_TOOL_NAMES.has(name)) {
    const url = readString(record?.url);
    return url ? { kind: "fetch", target: url } : { kind: "generic" };
  }
  return { kind: "generic" };
}

// ── Collapsed summary text ──

export function formatCollapsedToolSummaryText(value: string | undefined): string | undefined {
  const normalized = value?.trim().replace(/\s+/g, " ");
  if (!normalized) {
    return undefined;
  }
  const withoutConnector = normalized.replace(/^with\s+/i, "").trim();
  return withoutConnector || normalized;
}

function collapsedToolTextKey(value: string | undefined): string | undefined {
  return formatCollapsedToolSummaryText(value)
    ?.toLowerCase()
    .replace(/[\s._-]+/g, "");
}

export function formatDistinctCollapsedToolSummaryText(
  value: string | undefined,
  label: string | undefined,
): string | undefined {
  const displayValue = formatCollapsedToolSummaryText(value);
  if (!displayValue) {
    return undefined;
  }
  const valueKey = collapsedToolTextKey(displayValue);
  const labelKey = collapsedToolTextKey(label);
  return valueKey && labelKey && valueKey === labelKey ? undefined : displayValue;
}

export function formatCollapsedToolPreviewText(value: string | undefined): string | undefined {
  const normalized = formatCollapsedToolSummaryText(value);
  if (!normalized) {
    return undefined;
  }
  return normalized.length > 120 ? normalized.slice(0, 120) : normalized;
}

const TOOL_ARGUMENT_PREVIEW_KEYS = ["message", "prompt", "task", "instruction", "query", "text", "description"] as const;

/// First meaningful line of what the call was asked, for compact generic rows.
export function resolveCollapsedToolArgumentPreview(args: unknown): string | undefined {
  if (!args || typeof args !== "object" || Array.isArray(args)) {
    return undefined;
  }
  const record = args as Record<string, unknown>;
  for (const key of TOOL_ARGUMENT_PREVIEW_KEYS) {
    const value = record[key];
    if (typeof value !== "string") {
      continue;
    }
    const firstLine = value
      .split(/[\r\n]/)
      .find((line) => line.trim());
    const preview = formatCollapsedToolPreviewText(firstLine);
    if (preview) {
      return preview;
    }
  }
  return undefined;
}

// ── Runs of calls: one summary ──

type Category = "commands" | "reads" | "edits" | "writes" | "searches" | "fetches" | "other";

const ACTIVITY_CATEGORIES = new Map<string, Category>([
  ["exec", "commands"],
  ["bash", "commands"],
  ["shell", "commands"],
  ["read", "reads"],
  ["read_file", "reads"],
  ["view_image", "reads"],
  ["edit", "edits"],
  ["apply_patch", "edits"],
  ["write", "writes"],
  ["write_file", "writes"],
  ["grep", "searches"],
  ["glob", "searches"],
  ["find", "searches"],
  ["web_search", "searches"],
  ["run", "searches"],
  ["web_fetch", "fetches"],
  ["fetch", "fetches"],
]);

const CATEGORY_LABELS: Record<Category, [string, string]> = {
  commands: ["1 command", "{count} commands"],
  reads: ["1 read", "{count} reads"],
  edits: ["1 edit", "{count} edits"],
  writes: ["1 write", "{count} writes"],
  searches: ["1 search", "{count} searches"],
  fetches: ["1 fetch", "{count} fetches"],
  other: ["1 other operation", "{count} other operations"],
};

const OUTCOME_LABELS = {
  waiting: "{count} waiting for you",
  running: "{count} running",
  failed: "{count} failed",
  unknown: "{count} unknown",
} as const;

export type ToolGroupOutcome = keyof typeof OUTCOME_LABELS;

/// What a run of calls did, counted from the same outcomes its rows show.
export function describeToolGroup(cards: readonly ToolCard[], isWaiting: (card: ToolCard) => boolean) {
  const counts: Record<Category, number> = { commands: 0, reads: 0, edits: 0, writes: 0, searches: 0, fetches: 0, other: 0 };
  const outcomes: Record<ToolGroupOutcome, number> = { waiting: 0, running: 0, failed: 0, unknown: 0 };
  for (const card of cards) {
    counts[ACTIVITY_CATEGORIES.get(card.name.toLowerCase()) ?? "other"] += 1;
    const outcome = resolveToolCardOutcome(card, isWaiting(card));
    if (outcome !== "succeeded") {
      outcomes[outcome] += 1;
    }
  }
  const label = (Object.entries(counts) as [Category, number][])
    .filter(([, count]) => count > 0)
    .map(([kind, count]) => CATEGORY_LABELS[kind][count === 1 ? 0 : 1].replace("{count}", String(count)))
    .join(" · ");
  return {
    total: cards.length,
    label,
    outcomes: (Object.entries(outcomes) as [ToolGroupOutcome, number][])
      .filter(([, count]) => count > 0)
      .map(([kind, count]) => ({ kind, label: OUTCOME_LABELS[kind].replace("{count}", String(count)) })),
  };
}
