import { html, LitElement, nothing, type PropertyValues, type TemplateResult } from "lit";
import { customElement, property, state } from "lit/decorators.js";
import { repeat } from "lit/directives/repeat.js";
import { activeModalLayer } from "../lib/modal-layers.ts";
import { icons } from "../lib/icons.ts";
import { clockTime, shortTime, shortUpcoming } from "../lib/short-time.ts";
import { snoozeChoices } from "../lib/snooze.ts";
import { PRESENTATION_CHANGED } from "../menus/menu-surface.ts";
import type { HudPresentation } from "../presentation.ts";
import type { Delegation } from "../protocol/v2/Delegation";
import type { Notice } from "../protocol/v2/Notice";
import { waits, type NotificationPermission } from "../state/notices.ts";
import type { ComingReminder } from "../state/next-reminder.ts";
import "./hud-frame.ts";
import { renderRequestOptions, requestKey, respondToRequest } from "./jt-approval.ts";
import { draftOf } from "./jt-draft-review.ts";
import "./jt-menu.ts";
import type { MenuItem } from "./jt-menu.ts";
import { openTask } from "./ongoing-tasks.ts";

/// The user opened an item's conversation. The detail is the item's id.
export const OPEN_NOTICE = "open-notice";
/// The user looked at items: they are read. The detail is their ids.
export const READ_NOTICES = "read-notices";
/// The user took items off the mailbox. The detail is their ids.
export const REMOVE_NOTICES = "remove-notices";
/// The user put a reminder off. The detail is a `SnoozeRequest`.
export const SNOOZE_NOTICE = "snooze-notice";
export type SnoozeRequest = { id: string; until: Date };
/// The user brought back what they just took off.
export const UNDO_REMOVE = "undo-remove";
/// The mailbox closes.
export const CLOSE_MAILBOX = "close-mailbox";

const FILTERS = ["All", "Needs you", "Reminders"] as const;
type Filter = (typeof FILTERS)[number];

const EMPTY: Record<Filter, string> = {
  All: "You’re all caught up",
  "Needs you": "Nothing needs you",
  Reminders: "No reminders",
};

/// An item's kind: its icon, its name for assistive technology and the colour its row takes.
const KINDS: Record<Notice["kind"], { icon: TemplateResult; label: string; tone: "ask" | "done" | "gold" }> = {
  waiting: { icon: icons.ask, label: "Needs you", tone: "ask" },
  attention: { icon: icons.ask, label: "Needs attention", tone: "ask" },
  failed: { icon: icons.x, label: "Failed", tone: "ask" },
  finished: { icon: icons.check, label: "Finished", tone: "done" },
  reminder: { icon: icons.bell, label: "Reminder", tone: "gold" },
  watch: { icon: icons.eye, label: "Watch", tone: "gold" },
  digest: { icon: icons.fileText, label: "Summary", tone: "gold" },
};

function shows(filter: Filter, notice: Notice): boolean {
  switch (filter) {
    case "All": return true;
    case "Needs you": return waits(notice) || notice.kind === "attention";
    case "Reminders": return notice.kind === "reminder";
  }
}

/// JT's mailbox, beside the left panel: what JT reported, the latest first. A click opens an item in
/// place and marks it read; its conversation and its task have buttons of their own. Waiting work
/// shows its request's options and leaves only once it is answered; a draft it waits on is shown
/// whole. Everything else can be removed, with Undo until the removal is sent.
@customElement("jt-mailbox")
export class JtMailbox extends LitElement {
  @property({ attribute: false }) notices: readonly Notice[] = [];
  /// The reminders still to come, which Reminders lists before those already given.
  @property({ attribute: false }) coming: readonly ComingReminder[] = [];
  @property({ attribute: false }) permission: NotificationPermission | null = null;
  /// Every delegation JT knows of, by id: a waiting item's request is found in its work.
  @property({ attribute: false }) delegations: ReadonlyMap<string, Delegation> = new Map();
  /// Background requests whose answer is being sent, by `requestKey`.
  @property({ attribute: false }) answering: ReadonlySet<string> = new Set();
  /// Undo can still bring back what was just taken off.
  @property({ attribute: false }) undoable = false;
  /// What came of the last change that cannot be undone, such as a reminder put off.
  @property({ attribute: false }) note = "";
  /// The item to open in place, as a click on its notification asks.
  @property({ attribute: false }) shown: string | null = null;
  @state() private filter: Filter = "All";
  @state() private expanded: string | null = null;
  /// The reminder whose times to put it off to are open, and where.
  @state() private snoozing: { id: string; x: number; y: number } | null = null;
  /// What the last removal did, beside its Undo.
  @state() private said = "";

  createRenderRoot() {
    return this;
  }

  connectedCallback(): void {
    super.connectedCallback();
    document.addEventListener(PRESENTATION_CHANGED, this.onPresentation);
    document.addEventListener("keydown", this.onKeyDown);
    document.addEventListener("pointerdown", this.onPointerDown, true);
    void this.updateComplete.then(() => this.querySelector<HTMLElement>(".mailbox")?.focus({ preventScroll: true }));
  }

  disconnectedCallback(): void {
    super.disconnectedCallback();
    document.removeEventListener(PRESENTATION_CHANGED, this.onPresentation);
    document.removeEventListener("keydown", this.onKeyDown);
    document.removeEventListener("pointerdown", this.onPointerDown, true);
  }

  protected willUpdate(changed: PropertyValues<this>): void {
    if (changed.has("shown") && this.shown !== null) {
      this.filter = "All";
      this.expanded = this.shown;
    }
  }

  protected updated(changed: PropertyValues<this>): void {
    if (changed.has("shown") && this.shown !== null) {
      this.querySelector(".notice--open")?.scrollIntoView({ block: "nearest" });
    }
  }

  private onPresentation = (event: Event): void => {
    if (!(event as CustomEvent<HudPresentation>).detail.panelsOpen) this.close();
  };

  private onKeyDown = (event: KeyboardEvent): void => {
    // A dialog or a menu above the mailbox takes Escape first.
    if (event.key === "Escape" && !event.defaultPrevented && !activeModalLayer()) this.close();
  };

  /// A click elsewhere in the HUD puts the mailbox away; its tile closes it by itself.
  private onPointerDown = (event: PointerEvent): void => {
    const target = event.target as Element;
    if (this.contains(target) || target.closest(".context-mailbox, dialog, jt-menu, jt-toast-host")) return;
    this.close();
  };

  private close(): void {
    this.dispatchEvent(new CustomEvent(CLOSE_MAILBOX, { bubbles: true }));
  }

  private read(...ids: string[]): void {
    if (ids.length > 0) this.dispatchEvent(new CustomEvent(READ_NOTICES, { detail: ids, bubbles: true }));
  }

  private takeOff(said: string, ids: string[]): void {
    this.said = said;
    this.dispatchEvent(new CustomEvent(REMOVE_NOTICES, { detail: ids, bubbles: true }));
  }

  private toggle(notice: Notice): void {
    this.expanded = this.expanded === notice.id ? null : notice.id;
    if (!notice.read) this.read(notice.id);
  }

  /// The answers of the request a waiting item asks about, while its work still waits on it. A draft
  /// is answered only where it is shown whole, in the open item.
  private renderRequest(notice: Notice, open: boolean) {
    const delegation = notice.delegationId ? this.delegations.get(notice.delegationId) : undefined;
    const request = delegation?.waitingFor.find((candidate) => candidate.id === notice.requestId);
    if (!delegation || !request) return nothing;
    const busy = this.answering.has(requestKey(delegation.id, request.id));
    if (!draftOf(delegation, request)) {
      return renderRequestOptions(request, busy, (option) =>
        respondToRequest(this, { id: delegation.id, requestId: request.id, optionId: option.id }));
    }
    if (!open) {
      return html`<div class="approval__actions">
        <button type="button" class="approval__action notice__review" @click=${() => this.toggle(notice)}>Review draft</button>
      </div>`;
    }
    return html`<jt-draft-review .delegation=${delegation} .busy=${busy} .answer=${(optionId: string, draftHash: string) =>
      respondToRequest(this, { id: delegation.id, requestId: request.id, optionId, draftHash })}></jt-draft-review>`;
  }

  /// Where an open item leads: its conversation and its task.
  private renderLinks(notice: Notice) {
    const task = notice.delegationId && this.delegations.has(notice.delegationId) ? notice.delegationId : null;
    if (!notice.threadId && !task) return nothing;
    return html`<div class="notice__links">
      ${notice.threadId ? html`<button type="button" class="hud-cap" @click=${() => {
        this.dispatchEvent(new CustomEvent(OPEN_NOTICE, { detail: notice.id, bubbles: true }));
        this.close();
      }}>Open conversation</button>` : nothing}
      ${task ? html`<button type="button" class="hud-cap" @click=${(event: Event) => openTask(event.currentTarget!, task)}>Open task</button>` : nothing}
    </div>`;
  }

  private renderActions(notice: Notice) {
    const done = notice.kind === "reminder";
    const label = done ? "Done" : "Remove";
    return html`<span class="notice__actions">
      ${done ? html`<button type="button" class="hud-icon notice__snooze" title="Snooze" aria-label=${`Snooze: ${notice.title}`}
        aria-haspopup="menu" aria-expanded=${String(this.snoozing?.id === notice.id)}
        @click=${(event: MouseEvent) => {
          const button = (event.currentTarget as HTMLElement).getBoundingClientRect();
          this.snoozing = { id: notice.id, x: button.left, y: button.bottom + 4 };
        }}>${icons.snooze}</button>` : nothing}
      <button type="button" class="hud-icon notice__remove" title=${label} aria-label=${`${label}: ${notice.title}`}
        @click=${() => this.takeOff(done ? "Done" : "Removed", [notice.id])}>${done ? icons.check : icons.x}</button>
    </span>`;
  }

  private renderSnoozeMenu() {
    const snoozing = this.snoozing;
    if (!snoozing) return nothing;
    const choices = snoozeChoices();
    return html`<jt-menu
      .items=${choices.map(({ label, until }): MenuItem => ({ kind: "item", id: label, label, description: clockTime(until), icon: icons.snooze }))}
      .anchor=${snoozing}
      .label=${"Snooze"}
      .onSelect=${(label: string) => {
        const { until } = choices.find((choice) => choice.label === label)!;
        this.dispatchEvent(new CustomEvent<SnoozeRequest>(SNOOZE_NOTICE, { detail: { id: snoozing.id, until }, bubbles: true }));
      }}
      .onClose=${() => {
        this.snoozing = null;
      }}
    ></jt-menu>`;
  }

  private renderNotice(notice: Notice) {
    const open = this.expanded === notice.id;
    const waiting = waits(notice);
    const kind = KINDS[notice.kind];
    const label = notice.kind === "waiting" && notice.resolved ? "Answered" : kind.label;
    return html`<li class="hud-row notice notice--${kind.tone} ${notice.read ? "" : "notice--new"} ${
      open ? "notice--open" : ""} ${waiting ? "notice--waiting" : ""}"
      @click=${(event: MouseEvent) => {
        // Anywhere on the row opens it, beside its own buttons and a draft's text.
        if (!(event.target as Element).closest("button, .task-view__draft")) this.toggle(notice);
      }}>
      <span class="notice__icon" role="img" aria-label=${label} title=${label}>${kind.icon}</span>
      <button type="button" class="notice__open" aria-expanded=${String(open)} @click=${() => this.toggle(notice)}>
        <span class="notice__title" title=${notice.title}>${notice.title}</span>
        ${notice.body ? html`<span class="notice__body">${notice.body}</span>` : nothing}
        ${notice.read ? nothing : html`<span class="sr-only">New</span>`}
      </button>
      <span class="notice__aside">
        <time>${notice.occurrences > 1 ? `${notice.occurrences}× · ` : ""}${shortTime(notice.updatedAt)}</time>
        ${waiting ? nothing : this.renderActions(notice)}
      </span>
      <div class="notice__more">
        ${waiting ? this.renderRequest(notice, open) : nothing}
        ${open ? this.renderLinks(notice) : nothing}
      </div>
    </li>`;
  }

  /// A reminder still to come: its time, and nothing to press. The user changes it by asking JT.
  private renderComing({ name, nextRunAt }: ComingReminder) {
    const time = new Date(nextRunAt * 1000);
    const day = shortUpcoming(nextRunAt);
    const today = day === clockTime(time);
    return html`<li class="hud-row notice notice--gold notice--coming">
      <span class="notice__icon" role="img" aria-label="Coming reminder" title="Coming reminder">${icons.bell}</span>
      <div class="notice__open">
        <span class="notice__title" title=${name}>${name}</span>
        <span class="notice__body">${today ? "Today" : day} at ${clockTime(time)}</span>
      </div>
    </li>`;
  }

  render() {
    const coming = this.filter === "Reminders" ? this.coming : [];
    const listed = this.notices.filter((notice) => shows(this.filter, notice));
    const unread = this.notices.filter((notice) => !notice.read).map((notice) => notice.id);
    const clearable = listed.filter((notice) => !waits(notice)).map((notice) => notice.id);
    return html`
      <section class="hud-panel mailbox" role="dialog" aria-label="Mailbox" tabindex="-1">
        <hud-frame></hud-frame>
        <div class="panel-head">
          <h2 class="panel-title">Mailbox</h2>
          <button type="button" class="hud-cap mailbox__read" ?disabled=${unread.length === 0}
            @click=${() => this.read(...unread)}>Mark all read</button>
          <button type="button" class="hud-icon mailbox__close" title="Close" aria-label="Close" @click=${this.close}>${icons.x}</button>
        </div>
        <div class="mailbox__filters" role="tablist" aria-label="Show">
          ${FILTERS.map((filter) => html`<button type="button" role="tab" class="hud-cap"
            aria-selected=${String(filter === this.filter)}
            @click=${() => {
              this.filter = filter;
              this.expanded = null;
            }}>${filter}</button>`)}
        </div>
        ${listed.length === 0 && coming.length === 0
          ? html`<div class="mailbox__empty">${EMPTY[this.filter]}</div>`
          : html`<ul class="mailbox__list">${coming.map((reminder) => this.renderComing(reminder))}${repeat(listed, (notice) => notice.id, (notice) => this.renderNotice(notice))}</ul>`}
        ${this.permission === "denied"
          ? html`<div class="inbox-off" role="status">Notifications are off for JT. Turn them on in System Settings › Notifications.</div>`
          : nothing}
        <div class="mailbox__foot">
          <span class="mailbox__said" role="status">${this.undoable
            ? html`${this.said || "Removed"} <button type="button" class="hud-cap mailbox__undo" @click=${() =>
                this.dispatchEvent(new CustomEvent(UNDO_REMOVE, { bubbles: true }))}>Undo</button>`
            : this.note}</span>
          <button type="button" class="hud-cap mailbox__clear" ?disabled=${clearable.length === 0}
            @click=${() => this.takeOff("Cleared", clearable)}>Clear all</button>
        </div>
      </section>
      ${this.renderSnoozeMenu()}
    `;
  }
}
