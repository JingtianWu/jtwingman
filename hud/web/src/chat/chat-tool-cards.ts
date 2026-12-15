import { html, nothing, type TemplateResult } from "lit";
import { icons } from "../lib/icons.ts";
import type { Delegation } from "../protocol/v2/Delegation";
import { openTask } from "../components/ongoing-tasks.ts";
import {
  describeToolGroup,
  formatCollapsedToolPreviewText,
  formatCollapsedToolSummaryText,
  formatDistinctCollapsedToolSummaryText,
  isToolCardError,
  resolveCollapsedToolArgumentPreview,
  resolveToolCallView,
  resolveToolCardOutcome,
  resolveToolDisplay,
  type ToolCallView,
  type ToolCard,
  type ToolCardOutcome,
} from "./tool-cards.ts";

/// What a tool row needs from the chat around it.
export type ToolRenderOptions = {
  isWaiting: (card: ToolCard) => boolean;
  isExpanded: (key: string) => boolean;
  onToggle: (keys: readonly string[]) => void;
  /// The results a row shows beside its text: pictures, links and files.
  renderResults?: (card: ToolCard) => unknown;
};

const TOOL_ROW_VERBS: Partial<Record<ToolCallView["kind"], string>> = {
  read: "Read",
  search: "Searched",
  fetch: "Fetched",
};

const TOOL_ROW_ICONS: Partial<Record<ToolCallView["kind"], TemplateResult>> = {
  read: icons.fileText,
  search: icons.search,
  fetch: icons.globe,
};

export function syncToolDisclosureOverflow(event: Event): void {
  const disclosure = event.currentTarget;
  if (!(disclosure instanceof HTMLElement)) {
    return;
  }
  const content = disclosure.querySelector<HTMLElement>(".chat-tool-disclosure__content");
  disclosure.classList.toggle(
    "chat-tool-disclosure--overflowing",
    Boolean(content && content.scrollWidth > content.clientWidth),
  );
}

function resolveCollapsedToolSummaryParts(card: ToolCard, label: string, detail: string | undefined) {
  const argumentPreview = resolveCollapsedToolArgumentPreview(card.args);
  if (argumentPreview) {
    return { label, name: argumentPreview };
  }
  if (detail?.trim()) {
    return { label, name: detail };
  }
  return {
    label:
      typeof card.args === "string"
        ? (formatCollapsedToolPreviewText(card.inputText ?? card.args) ?? label)
        : label,
  };
}

function renderToolRowContent(card: ToolCard, view: ToolCallView) {
  const verb = TOOL_ROW_VERBS[view.kind];
  if (verb && view.target) {
    return html`
      <span class="chat-tool-row__verb">${verb}</span>
      <span class="chat-tool-row__target">${view.target}</span>
      ${view.targetDetail ? html`<span class="chat-tool-row__detail">${view.targetDetail}</span>` : nothing}
    `;
  }
  const display = resolveToolDisplay(card.name, card.args);
  const summary = resolveCollapsedToolSummaryParts(card, display.label, display.detail ?? card.detail);
  const displayLabel = formatCollapsedToolSummaryText(summary.label) ?? summary.label;
  const displayName = formatDistinctCollapsedToolSummaryText(summary.name, displayLabel);
  return html`
    <span class="chat-tool-msg-summary__label">${displayLabel}</span>
    ${displayName ? html`<span class="chat-tool-msg-summary__names">${displayName}</span>` : nothing}
  `;
}

function resolveToolRowText(card: ToolCard, view: ToolCallView): string {
  const verb = TOOL_ROW_VERBS[view.kind];
  if (verb && view.target) {
    return `${verb} ${view.target}`;
  }
  const display = resolveToolDisplay(card.name, card.args);
  const summary = resolveCollapsedToolSummaryParts(card, display.label, display.detail ?? card.detail);
  return [summary.label, summary.name].filter(Boolean).join(" ");
}

const OUTCOME_TEXT: Record<ToolCardOutcome, string> = {
  running: "Running",
  waiting: "Waiting for you",
  succeeded: "Completed",
  failed: "failed",
  unknown: "Outcome unknown",
};

/** Status belongs in the disclosure; diagnostics stay in the expanded tool output. */
export function renderToolOutcomeSummary(
  cards: readonly ToolCard[],
  isWaiting: (card: ToolCard) => boolean,
  includeCount = true,
) {
  const outcomes = describeToolGroup(cards, isWaiting).outcomes.filter(
    ({ kind }) => kind === "failed" || kind === "waiting",
  );
  if (outcomes.length === 0) {
    return nothing;
  }
  return outcomes.map(({ kind, label }) =>
    html`<span class=${kind === "failed" ? "chat-tool-failure" : "chat-tool-waiting"}
      >${includeCount ? label : OUTCOME_TEXT[kind]}</span
    >`,
  );
}

/** Neutral end-state line every expanded tool surface closes with. */
export function renderToolOutcome(outcome: ToolCardOutcome) {
  const label = outcome === "failed" ? "Failed" : OUTCOME_TEXT[outcome];
  return html`<div class="chat-tool-card__outcome">${label}</div>`;
}

// Plain tool output is the block's default content, so it carries no header;
// only input/error blocks need a label to stay distinguishable.
function renderToolDataBlock(params: { label?: string; text: string }) {
  const { label, text } = params;
  return html`
    <div class="chat-tool-card__block">
      ${label
        ? html`<div class="chat-tool-card__block-header">
            <span class="chat-tool-card__block-icon">${icons.zap}</span>
            <span class="chat-tool-card__block-label">${label}</span>
          </div>`
        : nothing}
      <pre class="chat-tool-card__block-content"><code>${text}</code></pre>
    </div>
  `;
}

const KV_MAX_KEYS = 12;
const KV_MAX_VALUE_CHARS = 400;

function formatKeyValue(value: unknown): string {
  if (typeof value === "string") {
    return value.slice(0, KV_MAX_VALUE_CHARS);
  }
  if (value === null || value === undefined) {
    return String(value);
  }
  if (typeof value === "number" || typeof value === "boolean" || typeof value === "bigint") {
    return String(value);
  }
  try {
    return JSON.stringify(value).slice(0, KV_MAX_VALUE_CHARS);
  } catch {
    return Object.prototype.toString.call(value);
  }
}

function renderArgsKeyValueList(args: Record<string, unknown>) {
  return html`
    <div class="chat-tool-kv">
      ${Object.entries(args).map(
        ([key, value]) => html`
          <div class="chat-tool-kv__row">
            <span class="chat-tool-kv__key">${key}:</span>
            <span class="chat-tool-kv__value">${formatKeyValue(value)}</span>
          </div>
        `,
      )}
    </div>
  `;
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return Boolean(value) && typeof value === "object" && !Array.isArray(value);
}

function canRenderArgsAsKeyValue(args: unknown): args is Record<string, unknown> {
  if (!isRecord(args)) {
    return false;
  }
  const keys = Object.keys(args);
  return keys.length > 0 && keys.length <= KV_MAX_KEYS;
}

// Args already represented in the collapsed row for kinds that summarize their primary target;
// everything else stays auditable on expand.
const ROW_SUMMARIZED_ARG_KEYS: Partial<Record<ToolCallView["kind"], ReadonlySet<string>>> = {
  read: new Set(["path", "file_path", "filePath", "notebook_path"]),
  search: new Set(["pattern", "query", "glob", "path"]),
  fetch: new Set(["url"]),
};

function extraArgsBeyondRowTarget(args: unknown, kind: ToolCallView["kind"]): Record<string, unknown> | null {
  if (!isRecord(args)) {
    return null;
  }
  const summarized = ROW_SUMMARIZED_ARG_KEYS[kind];
  if (!summarized) {
    return args;
  }
  const extras = Object.fromEntries(Object.entries(args).filter(([key]) => !summarized.has(key)));
  return Object.keys(extras).length > 0 ? extras : null;
}

export function renderExpandedToolCardContent(card: ToolCard, opts: ToolRenderOptions) {
  const view = resolveToolCallView(card.name, card.args);
  const display = resolveToolDisplay(card.name, card.args);
  const summarizedKind = view.kind === "read" || view.kind === "search" || view.kind === "fetch";
  const detail = summarizedKind ? display.detail : display.detail ? `with ${display.detail}` : undefined;
  const hasOutput = card.outputText !== undefined;
  const hasInput = Boolean(card.inputText?.trim());
  const isError = isToolCardError(card);
  const outcome = resolveToolCardOutcome(card, opts.isWaiting(card));
  const inputBlockArgs = summarizedKind ? extraArgsBeyondRowTarget(card.args, view.kind) : card.args;
  const showInputBlock = hasInput && (!summarizedKind || inputBlockArgs !== null);
  return html`
    <div class="chat-tool-card ${isError ? "chat-tool-card--error" : ""}">
      ${detail
        ? html`<div class="chat-tool-card__header">
            <div class="chat-tool-card__detail">${detail}</div>
          </div>`
        : nothing}
      ${showInputBlock
        ? canRenderArgsAsKeyValue(inputBlockArgs)
          ? renderArgsKeyValueList(inputBlockArgs)
          : renderToolDataBlock({ label: "Tool input", text: card.inputText! })
        : nothing}
      ${hasOutput
        ? renderToolDataBlock({ ...(isError ? { label: "Tool error" } : {}), text: card.outputText! })
        : isError
          ? renderToolDataBlock({ label: "Tool error", text: "No output — tool failed." })
          : nothing}
      ${opts.renderResults?.(card) ?? nothing}
      ${renderToolOutcome(outcome)}
    </div>
  `;
}

export function renderToolCard(card: ToolCard, opts: ToolRenderOptions) {
  const waiting = opts.isWaiting(card);
  const outcome = resolveToolCardOutcome(card, waiting);
  const view = resolveToolCallView(card.name, card.args);
  const key = `tool:${card.id}`;
  const expanded = opts.isExpanded(key);
  const isRunning = outcome === "running" || outcome === "waiting";
  return html`
    <div class="chat-tool-msg-collapse chat-tool-msg-collapse--manual ${expanded ? "is-open" : ""}"
      data-tool-call=${card.id} data-outcome=${outcome}>
      <button
        class="chat-inline-disclosure chat-tool-msg-summary chat-tool-row ${isRunning ? "chat-tool-row--running" : ""}"
        type="button"
        aria-expanded=${String(expanded)}
        aria-label=${`${resolveToolRowText(card, view)} · ${OUTCOME_TEXT[outcome]}`}
        @pointerenter=${syncToolDisclosureOverflow}
        @focus=${syncToolDisclosureOverflow}
        @click=${() => opts.onToggle([key])}
      >
        <span class="chat-tool-msg-summary__icon">${TOOL_ROW_ICONS[view.kind] ?? icons.puzzle}</span>
        <span class="chat-tool-disclosure__content">${renderToolRowContent(card, view)}</span>
        ${expanded
          ? nothing
          : html`<span class=${outcome === "failed" ? "chat-tool-failure" : "chat-tool-waiting"}>${OUTCOME_TEXT[outcome]}</span>`}
        <span class="chat-tool-row__chevron" aria-hidden="true">${icons.chevronRight}</span>
      </button>
      ${expanded ? html`<div class="chat-tool-msg-body">${renderExpandedToolCardContent(card, opts)}</div>` : nothing}
    </div>
  `;
}

/// A run of calls as one summary row. It is open while any of its calls waits for the user.
export function renderActivityGroup(key: string, cards: readonly ToolCard[], opts: ToolRenderOptions) {
  const waiting = cards.some(opts.isWaiting);
  // Keep the group's disclosure with its members when older history changes its first row.
  const keys = cards.map((card) => `group:${card.id}`);
  const expanded = waiting || keys.some(opts.isExpanded);
  const summary = describeToolGroup(cards, opts.isWaiting);
  const running = cards.some((card) => {
    const outcome = resolveToolCardOutcome(card, opts.isWaiting(card));
    return outcome === "running" || outcome === "waiting";
  });
  const inlineOutcomes = summary.outcomes.filter(({ kind }) => kind !== "failed" && kind !== "waiting");
  return html`
    <div class="chat-activity-group ${expanded ? "is-open" : ""}" data-tool-group=${key}>
      <button
        class="chat-inline-disclosure chat-activity-group__summary ${running ? "chat-tool-row--running" : ""}"
        type="button"
        aria-expanded=${String(expanded)}
        ?disabled=${waiting}
        @pointerenter=${syncToolDisclosureOverflow}
        @focus=${syncToolDisclosureOverflow}
        @click=${() => opts.onToggle(keys)}
      >
        <span class="chat-activity-group__icon">${icons.listTree}</span>
        <span class="chat-tool-disclosure__content">
          <span class="chat-activity-group__label">${summary.label}</span>
        </span>
        ${inlineOutcomes.map(({ label }) => html`<span class="muted">${label}</span>`)}
        ${renderToolOutcomeSummary(cards, opts.isWaiting, true)}
        <span class="chat-tool-row__chevron" aria-hidden="true">${icons.chevronRight}</span>
      </button>
      <div class="chat-activity-group__body" ?hidden=${!expanded}>
        ${expanded ? cards.map((card) => renderToolCard(card, opts)) : nothing}
      </div>
    </div>
  `;
}

// ── Task cards: work JT handed off ──

const EXECUTORS: Record<string, string> = { codex: "Codex", claude: "Claude Code", gemini: "Gemini CLI" };

/// What a `delegate` call returned when it started its work.
function delegateResult(card: ToolCard): Record<string, unknown> | null {
  if (!card.outputText || isToolCardError(card)) {
    return null;
  }
  try {
    const result = JSON.parse(card.outputText) as unknown;
    return isRecord(result) ? result : null;
  } catch {
    return null;
  }
}

/// The delegation a `delegate` call started, as its result names it.
export function delegationIdOf(card: ToolCard): string | null {
  const result = delegateResult(card);
  return typeof result?.delegation_id === "string" ? result.delegation_id : null;
}

export function isTaskCard(card: ToolCard): boolean {
  return card.name === "delegate";
}

/// A `delegate` call as history: the work as delegated, who took it and how the call came out,
/// "Running in background" once it started the work. The work's live state is in Ongoing tasks,
/// the mailbox and the task's view, so the card reads the same live and reloaded. Once its work is
/// known, a click opens the task's view.
export function renderTaskCard(card: ToolCard, delegation: Delegation | undefined, opts: ToolRenderOptions) {
  const args = isRecord(card.args) ? card.args : {};
  const instruction = typeof args.instruction === "string" ? args.instruction : "";
  const started = delegateResult(card);
  const executorId =
    typeof started?.executor === "string"
      ? started.executor
      : typeof args.executor === "string"
        ? args.executor
        : "codex";
  const outcome = resolveToolCardOutcome(card, opts.isWaiting(card));
  const state =
    outcome === "failed"
      ? "Could not start"
      : outcome === "waiting"
        ? "Waiting for you"
        : outcome === "unknown"
          ? "Outcome unknown"
          : outcome === "running"
            ? "Starting"
            : "Running in background";
  const said = outcome === "failed" ? (card.outputText ?? null) : null;
  return html`
    <div class="chat-task-card task task--${outcome}" data-tool-call=${card.id}
      data-delegation=${delegation?.id ?? nothing}
      role=${delegation ? "button" : nothing} tabindex=${delegation ? "0" : nothing}
      @click=${(event: Event) => {
        if (delegation) openTask(event.currentTarget!, delegation.id);
      }}
      @keydown=${(event: KeyboardEvent) => {
        if (!delegation || (event.key !== "Enter" && event.key !== " ")) return;
        event.preventDefault();
        openTask(event.currentTarget!, delegation.id);
      }}>
      <div class="chat-task-card__head">
        <span class="chat-tool-msg-summary__icon">${icons.listChecks}</span>
        <span class="task__work" title=${instruction}>${instruction}</span>
      </div>
      <div class="task__state">${EXECUTORS[executorId] ?? executorId} · ${state}</div>
      ${said ? html`<div class="task__said" title=${said}>${said}</div>` : nothing}
    </div>
  `;
}
