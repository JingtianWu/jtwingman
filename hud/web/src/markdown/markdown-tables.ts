import { render } from "lit";
import type { MarkdownIt } from "markdown-it";
import { copyToClipboard } from "../lib/clipboard.ts";
import { icons } from "../lib/icons.ts";
import { escapeMarkdownHtml } from "./markdown-text.ts";

const tableShellSelector = ".chat-text .markdown-table[data-table-interactions]";
const tableViewportSelector = ".markdown-table__viewport";
const enhancedTableShells = new WeakSet<HTMLElement>();
const tableOwnerStates = new WeakMap<HTMLElement, TableOwnerState>();
const tableCopyResetTimers = new WeakMap<HTMLElement, ReturnType<typeof setTimeout>>();
const tableCopyAttempts = new WeakMap<HTMLElement, number>();

type TableOwnerState = {
  release: () => void;
  sync: () => void;
};

function tableInteractionsEnabled(env: unknown): boolean {
  return (
    typeof env === "object" &&
    env !== null &&
    "tableInteractions" in env &&
    env.tableInteractions === "enabled"
  );
}

export function installMarkdownTables(markdownParser: MarkdownIt): void {
  const defaultTableOpen = markdownParser.renderer.rules.table_open;
  const defaultTableClose = markdownParser.renderer.rules.table_close;
  markdownParser.renderer.rules.table_open = (tokens, index, options, env, renderer) => {
    if (!tableInteractionsEnabled(env)) {
      return defaultTableOpen?.(tokens, index, options, env, renderer) ?? "<table>\n";
    }
    return '<div class="markdown-table" data-table-interactions><div class="markdown-table__viewport"><table>';
  };
  markdownParser.renderer.rules.table_close = (tokens, index, options, env, renderer) => {
    if (!tableInteractionsEnabled(env)) {
      return defaultTableClose?.(tokens, index, options, env, renderer) ?? "</table>\n";
    }
    return `</table></div><div class="markdown-table__actions"><button type="button" class="markdown-table__copy" aria-label="${escapeMarkdownHtml("Copy table")}"></button></div></div>`;
  };
}

export function markdownTableCopyText(table: HTMLTableElement): string {
  return [...table.rows]
    .map((row) => [...row.cells].map((cell) => cell.textContent?.trim() ?? "").join("\t"))
    .join("\n");
}

function syncTableOverflow(shell: HTMLElement): void {
  const viewport = shell.querySelector<HTMLElement>(tableViewportSelector);
  if (!viewport) {
    return;
  }
  const overflows = viewport.scrollWidth - viewport.clientWidth > 1;
  shell.classList.toggle("markdown-table--can-scroll-left", overflows && viewport.scrollLeft > 1);
  shell.classList.toggle(
    "markdown-table--can-scroll-right",
    overflows && viewport.scrollLeft + viewport.clientWidth < viewport.scrollWidth - 1,
  );
}

function enhanceTableShell(shell: HTMLElement): void {
  if (enhancedTableShells.has(shell)) {
    syncTableOverflow(shell);
    return;
  }
  const viewport = shell.querySelector<HTMLElement>(tableViewportSelector);
  const copy = shell.querySelector<HTMLElement>(".markdown-table__copy");
  if (!viewport || !copy) {
    return;
  }
  enhancedTableShells.add(shell);
  render(icons.copy, copy);
  viewport.addEventListener("scroll", () => syncTableOverflow(shell), { passive: true });
  syncTableOverflow(shell);
}

export function enhanceMarkdownTables(owner: HTMLElement): TableOwnerState {
  let state = tableOwnerStates.get(owner);
  if (!state) {
    const observedViewports = new Set<HTMLElement>();
    const resizeObserver =
      typeof ResizeObserver === "function"
        ? new ResizeObserver((entries) => {
            for (const entry of entries) {
              const shell = entry.target.closest<HTMLElement>(tableShellSelector);
              if (shell) {
                syncTableOverflow(shell);
              }
            }
          })
        : null;
    const syncOwnerTables = () => {
      for (const viewport of observedViewports) {
        if (!viewport.isConnected || !owner.contains(viewport)) {
          resizeObserver?.unobserve(viewport);
          observedViewports.delete(viewport);
        }
      }
      for (const shell of owner.querySelectorAll<HTMLElement>(tableShellSelector)) {
        const viewport = shell.querySelector<HTMLElement>(tableViewportSelector);
        enhanceTableShell(shell);
        if (viewport && !observedViewports.has(viewport)) {
          observedViewports.add(viewport);
          resizeObserver?.observe(viewport);
        }
      }
    };
    const mutationObserver = new MutationObserver(syncOwnerTables);
    mutationObserver.observe(owner, { childList: true, subtree: true });
    state = {
      release: () => {
        mutationObserver.disconnect();
        resizeObserver?.disconnect();
      },
      sync: syncOwnerTables,
    };
    tableOwnerStates.set(owner, state);
  }
  state.sync();
  return state;
}

export function releaseMarkdownTables(owner: HTMLElement): void {
  const state = tableOwnerStates.get(owner);
  tableOwnerStates.delete(owner);
  state?.release();
}

export function handleMarkdownTableInteraction(event: Event): void {
  const target = event.target;
  if (!(target instanceof Element)) {
    return;
  }
  const shell = target.closest<HTMLElement>(tableShellSelector);
  if (!shell) {
    return;
  }
  enhanceTableShell(shell);
  const table = shell.querySelector<HTMLTableElement>("table");
  if (!table) {
    return;
  }
  const copy = target.closest<HTMLElement>(".markdown-table__copy");
  if (copy) {
    const attempt = (tableCopyAttempts.get(copy) ?? 0) + 1;
    tableCopyAttempts.set(copy, attempt);
    const isCurrent = () => copy.isConnected && tableCopyAttempts.get(copy) === attempt;
    void copyToClipboard(markdownTableCopyText(table), isCurrent).then((copied) => {
      if (!isCurrent()) {
        return;
      }
      copy.setAttribute("aria-label", copied ? "Copied!" : "Copy failed");
      render(copied ? icons.check : icons.copy, copy);
      clearTimeout(tableCopyResetTimers.get(copy));
      const resetTimer = setTimeout(
        () => {
          render(icons.copy, copy);
          copy.setAttribute("aria-label", "Copy table");
          tableCopyResetTimers.delete(copy);
        },
        copied ? 1500 : 2000,
      );
      tableCopyResetTimers.set(copy, resetTimer);
    });
  }
}
