import { html, LitElement, nothing } from "lit";
import { customElement, property, state } from "lit/decorators.js";
import { repeat } from "lit/directives/repeat.js";
import { shouldSwapOnHover } from "../conversations/drag.ts";
import type { SectionId } from "../conversations/page-state.ts";
import { renderHoverMarquee } from "../lib/hover-marquee.ts";
import { icons } from "../lib/icons.ts";
import { shortTime } from "../lib/short-time.ts";
import type { ConversationListState, ConversationRow } from "../state/conversations.ts";
import type { WorkState } from "../state/delegations.ts";
import "./jt-menu.ts";
import type { MenuItem } from "./jt-menu.ts";

export type RowAction =
  | "open"
  | "rename"
  | "pin"
  | "unpin"
  | "mark-unread"
  | "mark-read"
  | "archive"
  | "unarchive"
  | "delete";

const CONVERSATION_DRAG_TYPE = "application/x-jt-conversation";

type OpenMenu =
  | { kind: "row"; row: ConversationRow; x: number; y: number }
  | { kind: "section"; section: SectionId; x: number; y: number };

const EMPTY_STATE: ConversationListState = {
  pinned: [],
  recents: [],
  hasMoreRecents: false,
  loadingRecents: false,
  search: null,
  showArchived: false,
  sort: { pinned: "recency", recents: "recency" },
  activeId: null,
  error: null,
};

/// A ring around the row's dot while the conversation's delegated work runs or waits.
function renderWork(work: WorkState | undefined) {
  if (!work) return nothing;
  const label = work === "waiting" ? "Work waiting for you" : "Work running";
  return html`<span class="session-glyph__work session-glyph__work--${work}" role="img" aria-label=${label}></span>`;
}

/// The two independently ordered sections, or search results in their place.
@customElement("jt-conversations")
export class JtConversations extends LitElement {
  @property({ attribute: false }) list: ConversationListState = EMPTY_STATE;
  /// What each conversation's delegated work is doing.
  @property({ attribute: false }) work: ReadonlyMap<string, WorkState> = new Map();
  @state() private menu: OpenMenu | null = null;
  @state() private collapsed = new Set<string>();
  @state() private draggingId: string | null = null;
  /// The section order while a drag is in flight: rows shift as the drag passes them,
  /// the order commits on drop, and a cancelled drag puts it back.
  @state() private dragOrder: string[] | null = null;
  private dragSection: SectionId | null = null;
  /// The row under the pointer, from pointer events: the web view's :hover sticks to rows a
  /// drag moved, so the rows never read the pseudo-class.
  @state() private hoveredId: string | null = null;
  /// Read aloud after a keyboard move.
  @state() private announcement = "";

  createRenderRoot() {
    return this;
  }

  private act(action: RowAction, row: ConversationRow): void {
    this.dispatchEvent(new CustomEvent("row-action", { detail: { action, row }, bubbles: true }));
  }

  private openRowMenu(row: ConversationRow, x: number, y: number): void {
    this.menu = { kind: "row", row, x, y };
  }

  private rowMenuItems(row: ConversationRow): MenuItem[] {
    if (row.archived) {
      return [
        { kind: "item", id: "unarchive", label: "Restore conversation", icon: icons.archiveRestore },
        { kind: "separator" },
        { kind: "item", id: "delete", label: "Delete", icon: icons.trash, danger: true },
      ];
    }
    return [
      { kind: "item", id: "rename", label: "Rename", icon: icons.edit },
      row.pinned
        ? { kind: "item", id: "unpin", label: "Unpin conversation", icon: icons.pinOff }
        : { kind: "item", id: "pin", label: "Pin conversation", icon: icons.pin },
      row.unread
        ? { kind: "item", id: "mark-read", label: "Mark as read", icon: icons.check }
        : { kind: "item", id: "mark-unread", label: "Mark as unread", icon: icons.circle },
      { kind: "separator" },
      { kind: "item", id: "archive", label: "Archive conversation", icon: icons.archive },
      { kind: "separator" },
      { kind: "item", id: "delete", label: "Delete", icon: icons.trash, danger: true },
    ];
  }

  private sectionMenuItems(section: SectionId): MenuItem[] {
    const sort = this.list.sort[section];
    return [
      { kind: "title", label: "Sort by" },
      { kind: "item", id: "sort:recency", label: "Last updated", checked: sort === "recency" },
      { kind: "item", id: "sort:manual", label: "Manual order", checked: sort === "manual" },
    ];
  }

  private toggleSection(id: string): void {
    const next = new Set(this.collapsed);
    if (next.has(id)) {
      next.delete(id);
    } else {
      next.add(id);
    }
    this.collapsed = next;
  }

  // Dragging is allowed in either section, and a drop saves the arrangement on
  // screen as the section's manual order.
  private onDragStart(event: DragEvent, row: ConversationRow): void {
    if (row.draft || row.archived || this.list.search || !event.dataTransfer) {
      return;
    }
    // A private type: nothing a text field could take.
    event.dataTransfer.effectAllowed = "move";
    event.dataTransfer.setData(CONVERSATION_DRAG_TYPE, row.id);
    this.dragSection = row.pinned ? "pinned" : "recents";
    this.dragOrder = this.list[this.dragSection].filter((item) => !item.draft).map((item) => item.id);
    this.hoveredId = null;
    // The browser takes the drag's picture from the row after this handler; the row is
    // hidden only once that picture exists, so the picture is of the visible row.
    requestAnimationFrame(() => {
      if (this.dragOrder !== null) {
        this.draggingId = row.id;
      }
    });
    // The whole document accepts the drag while it is in flight, so a release anywhere is
    // a drop and not a snap-back; a release outside the list puts the order back.
    document.addEventListener("dragover", this.acceptDragAnywhere);
    document.addEventListener("drop", this.dropOutside);
  }

  private onDragOver(event: DragEvent, row: ConversationRow): void {
    const dragging = this.draggingId;
    if (dragging === null || this.dragOrder === null || row.draft || (row.pinned ? "pinned" : "recents") !== this.dragSection) {
      return;
    }
    event.preventDefault();
    if (event.dataTransfer) {
      event.dataTransfer.dropEffect = "move";
    }
    const rect = (event.currentTarget as HTMLElement).getBoundingClientRect();
    const dragIndex = this.dragOrder.indexOf(dragging);
    const hoverIndex = this.dragOrder.indexOf(row.id);
    if (
      !shouldSwapOnHover({ dragIndex, hoverIndex, pointerY: event.clientY, hoverTop: rect.top, hoverBottom: rect.bottom })
    ) {
      return;
    }
    this.moveEntry(dragging, hoverIndex);
  }

  private moveEntry(id: string, toIndex: number): void {
    if (this.dragOrder === null) {
      return;
    }
    const next = this.dragOrder.filter((item) => item !== id);
    next.splice(toIndex, 0, id);
    this.dragOrder = next;
  }

  private onDrop(event: DragEvent): void {
    event.preventDefault();
    const order = this.dragOrder;
    const section = this.dragSection;
    const targetSection = (event.target as Element).closest<HTMLElement>("[data-session-section]")?.dataset.sessionSection;
    this.finishDrag();
    if (section !== null && section === targetSection && order !== null && order.join() !== this.list[section].filter((item) => !item.draft).map((item) => item.id).join()) {
      this.dispatchEvent(new CustomEvent("reorder-section", { detail: { section, orderedIds: order }, bubbles: true }));
    }
  }

  private acceptDragAnywhere = (event: DragEvent): void => {
    if (this.dragOrder !== null) {
      event.preventDefault();
      if (event.dataTransfer) {
        event.dataTransfer.dropEffect = "move";
      }
    }
  };

  private dropOutside = (event: DragEvent): void => {
    event.preventDefault();
    this.finishDrag();
  };

  /// A drag that ended anywhere but on the list puts the order back.
  private finishDrag(): void {
    this.draggingId = null;
    this.dragOrder = null;
    this.dragSection = null;
    document.removeEventListener("dragover", this.acceptDragAnywhere);
    document.removeEventListener("drop", this.dropOutside);
  }

  private onPointerOver(event: PointerEvent): void {
    if (this.dragOrder !== null) {
      return;
    }
    const row = (event.target as HTMLElement).closest<HTMLElement>("[data-session-key]");
    this.hoveredId = row?.dataset.sessionKey ?? null;
  }

  // The keyboard equivalent of the drag.
  private onRowKeyDown(event: KeyboardEvent, row: ConversationRow): void {
    if (row.draft || row.archived || this.list.search || !event.altKey || event.ctrlKey || event.metaKey) {
      return;
    }
    if (event.key !== "ArrowUp" && event.key !== "ArrowDown") {
      return;
    }
    event.preventDefault();
    event.stopPropagation();
    const section = row.pinned ? "pinned" : "recents";
    const ids = this.list[section].filter((item) => !item.draft).map((item) => item.id);
    const index = ids.indexOf(row.id);
    const target = index + (event.key === "ArrowUp" ? -1 : 1);
    if (index < 0 || target < 0 || target >= ids.length) {
      return;
    }
    ids.splice(index, 1);
    ids.splice(target, 0, row.id);
    this.announcement = `Moved to position ${target + 1} of ${ids.length}`;
    this.dispatchEvent(new CustomEvent("reorder-section", { detail: { section, orderedIds: ids }, bubbles: true }));
  }

  render() {
    const { list } = this;
    if (list.search) {
      return html`
        <div class="sidebar-recent-sessions" @pointerover=${this.onPointerOver} @pointerleave=${() => {
          this.hoveredId = null;
        }}>
          ${list.search.error ? html`<div class="sidebar-session-error" role="alert">${list.search.error}</div>` : nothing}
          ${list.search.rows.length === 0
            ? list.search.error ? nothing : html`<span class="sidebar-session-empty-hint">
                ${list.search.loading ? "Searching…" : "No conversations match."}
              </span>`
            : html`<div class="sidebar-recent-sessions__list" role="list" aria-label="Search results">
                ${repeat(list.search.rows, (row) => row.id, (row) => this.renderRow(row))}
              </div>`}
          ${this.renderPagination(list.search.hasMore, list.search.loading)}
        </div>
        ${this.renderMenu()}
      `;
    }
    return html`
      <div class="sidebar-recent-sessions" @pointerover=${this.onPointerOver} @pointerleave=${() => {
        this.hoveredId = null;
      }} @drop=${this.onDrop} @dragover=${(event: DragEvent) => {
        if (this.dragOrder !== null) {
          event.preventDefault();
          if (event.dataTransfer) {
            event.dataTransfer.dropEffect = "move";
          }
        }
      }}>
        ${list.error ? html`<div class="sidebar-session-error" role="alert">${list.error}</div>` : nothing}
        <p class="sr-only">Conversations in either section can be reordered by dragging, or with Option and the arrow keys.</p>
        <p class="sr-only" role="status" aria-live="polite">${this.announcement}</p>
        ${!list.showArchived ? this.renderSection("pinned", "Pinned", this.sectionRows("pinned")) : nothing}
        ${this.renderSection("recents", list.showArchived ? "Archived" : "Recents", this.sectionRows("recents"))}
        ${this.renderPagination(list.hasMoreRecents, list.loadingRecents)}
        ${list.showArchived && list.recents.length === 0
          ? html`<span class="sidebar-session-empty-hint">No archived conversations.</span>`
          : nothing}
        ${!list.showArchived && list.recents.length === 0 && list.pinned.length === 0
          ? html`<span class="sidebar-session-empty-hint">No conversations yet.</span>`
          : nothing}
      </div>
      ${this.renderMenu()}
    `;
  }

  private renderPagination(hasMore: boolean, loading: boolean) {
    return hasMore ? html`<div class="sidebar-session-pagination">
      <button
        type="button"
        class="hud-cap sidebar-session-pagination__button"
        ?disabled=${loading}
        aria-busy=${String(loading)}
        @click=${() => this.dispatchEvent(new CustomEvent("load-more", { bubbles: true }))}
      >Show more</button>
    </div>` : nothing;
  }

  /// Section-local preview; drafts and newly arrived rows are never discarded.
  private sectionRows(section: SectionId): ConversationRow[] {
    const rows = this.list[section];
    const order = this.dragOrder;
    if (order === null || this.dragSection !== section) return rows;
    const byId = new Map(rows.map((row) => [row.id, row]));
    const ordered = new Set(order);
    return [...rows.filter((row) => row.draft), ...order.flatMap((id) => byId.get(id) ?? []),
      ...rows.filter((row) => !row.draft && !ordered.has(row.id))];
  }

  private renderSection(section: SectionId, label: string, rows: ConversationRow[]) {
    const collapsed = this.collapsed.has(section);
    const menuOpen = this.menu?.kind === "section" && this.menu.section === section;
    return html`
      <div class="sidebar-recent-sessions__group ${collapsed ? "sidebar-recent-sessions__group--collapsed" : ""}" data-session-section=${section}>
        <div class="sidebar-recent-sessions__head">
          <button
            type="button"
            class="sidebar-session-group-toggle"
            aria-expanded=${String(!collapsed)}
            aria-label=${label}
            @click=${() => this.toggleSection(section)}
          >
            ${renderHoverMarquee(label, "sidebar-recent-sessions__label-text")}
            <span class="sidebar-session-group-toggle__icon" aria-hidden="true">${collapsed ? icons.chevronRight : icons.chevronDown}</span>
            ${section === "pinned" && collapsed && rows.length > 0 ? html`<span class="sidebar-session-group-count">${rows.length}</span>` : nothing}
          </button>
          ${!this.list.showArchived
            ? html`<button
                type="button"
                class="hud-icon sidebar-session-group-actions"
                title="Sort"
                aria-label="Sort ${label}"
                aria-haspopup="menu"
                aria-expanded=${String(menuOpen)}
                @click=${(event: MouseEvent) => {
                  event.stopPropagation();
                  const rect = (event.currentTarget as HTMLElement).getBoundingClientRect();
                  this.menu = { kind: "section", section, x: rect.right - 272, y: rect.bottom + 4 };
                }}
              >
                ${icons.moreHorizontal}
              </button>`
            : nothing}
        </div>
        ${collapsed || (section === "pinned" && rows.length === 0)
          ? nothing
          : html`<div class="sidebar-recent-sessions__list" role="list" aria-label=${label}>
              ${repeat(rows, (row) => row.id, (row) => this.renderRow(row))}
            </div>`}
      </div>
    `;
  }

  private renderRow(row: ConversationRow) {
    const menuOpen = this.menu?.kind === "row" && this.menu.row.id === row.id;
    const work = this.work.get(row.id);
    const pinLabel = row.pinned ? "Unpin conversation" : "Pin conversation";
    const rowClass = [
      "sidebar-recent-session",
      "session-row-host",
      row.archived ? "sidebar-session--archived" : "",
      row.draft ? "sidebar-recent-session--draft" : "",
      row.active ? "sidebar-recent-session--active" : "",
      this.hoveredId === row.id && this.dragOrder === null ? "sidebar-recent-session--hovered" : "",
      row.pinned ? "session-row-host--pinned" : "",
      this.draggingId === row.id ? "sidebar-recent-session--dragging" : "",
    ]
      .filter(Boolean)
      .join(" ");
    const openMenuFromEvent = (event: MouseEvent) => {
      event.preventDefault();
      this.openRowMenu(row, event.clientX, event.clientY);
    };
    return html`
      <div
        class=${rowClass}
        data-session-key=${row.id}
        role="listitem"
        draggable=${!row.archived && !row.draft && !this.list.search ? "true" : "false"}
        @dragstart=${(event: DragEvent) => this.onDragStart(event, row)}
        @dragover=${(event: DragEvent) => this.onDragOver(event, row)}
        @dragend=${this.finishDrag}
        @keydown=${(event: KeyboardEvent) => this.onRowKeyDown(event, row)}
        @contextmenu=${openMenuFromEvent}
      >
        <a
          href="#"
          class="sidebar-recent-session__link"
          draggable="false"
          aria-current=${row.active ? "page" : nothing}
          aria-disabled=${row.archived ? "true" : nothing}
          @click=${(event: MouseEvent) => {
            event.preventDefault();
            if (!row.archived) {
              this.act("open", row);
            }
          }}
        >
          <span class="sidebar-recent-session__text">${renderHoverMarquee(row.title, "sidebar-recent-session__name")}</span>
          ${row.activeAt === null ? nothing : html`<time class="sidebar-recent-session__time">${shortTime(row.activeAt)}</time>`}
          ${work || row.unread
            ? html`<span class="sidebar-session-indicator">
                ${renderWork(work)}
                ${row.unread ? html`<span class="session-glyph__badge session-glyph__badge--unread" role="img" aria-label="Unread"></span>` : nothing}
              </span>`
            : nothing}
        </a>
        ${row.draft
          ? nothing
          : html`<span class="sidebar-recent-session__aside session-row-aside">
              <span class="session-row-actions">
                ${row.archived
                  ? nothing
                  : html`<button
                      class="hud-icon session-action session-action--pin"
                      type="button"
                      title=${pinLabel}
                      aria-label=${pinLabel}
                      @click=${() => this.act(row.pinned ? "unpin" : "pin", row)}
                    >
                      ${icons.pin}
                    </button>`}
                <button
                  class="hud-icon session-action"
                  type="button"
                  aria-label="Actions for ${row.title}"
                  aria-haspopup="menu"
                  aria-expanded=${String(menuOpen)}
                  @click=${(event: MouseEvent) => {
                    event.stopPropagation();
                    const rect = (event.currentTarget as HTMLElement).getBoundingClientRect();
                    this.openRowMenu(row, rect.right - 272, rect.bottom + 4);
                  }}
                >
                  ${icons.moreHorizontal}
                </button>
              </span>
            </span>`}
      </div>
    `;
  }

  private renderMenu() {
    const menu = this.menu;
    if (!menu) {
      return nothing;
    }
    if (menu.kind === "row") {
      return html`<jt-menu
        .items=${this.rowMenuItems(menu.row)}
        .anchor=${{ x: menu.x, y: menu.y }}
        .label=${`Actions for ${menu.row.title}`}
        .onSelect=${(id: string) => this.act(id as RowAction, menu.row)}
        .onClose=${() => {
          this.menu = null;
        }}
      ></jt-menu>`;
    }
    return html`<jt-menu
      .items=${this.sectionMenuItems(menu.section)}
      .anchor=${{ x: menu.x, y: menu.y }}
      .label=${"Sort"}
      .onSelect=${(id: string) => {
        const sort = id === "sort:manual" ? "manual" : "recency";
        this.dispatchEvent(new CustomEvent("sort-section", { detail: { section: menu.section, sort }, bubbles: true }));
      }}
      .onClose=${() => {
        this.menu = null;
      }}
    ></jt-menu>`;
  }
}
