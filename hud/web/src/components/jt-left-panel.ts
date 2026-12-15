import { html, LitElement, nothing } from "lit";
import { customElement, property, state } from "lit/decorators.js";
import { icons } from "../lib/icons.ts";
import type { ConversationListState } from "../state/conversations.ts";
import { VOICE_MESSAGE, voiceChoice, voiceMenuItems, type VoiceSnapshot } from "../voice.ts";
import { renderCollapseArrow } from "./collapse-arrow.ts";
import "./hud-frame.ts";
import "./jt-context-card.ts";
import "./jt-conversations.ts";
import "./jt-mailbox.ts";
import type { Delegation } from "../protocol/v2/Delegation";
import type { Notice } from "../protocol/v2/Notice";
import type { Pause } from "../protocol/v2/Pause";
import type { WorkState } from "../state/delegations.ts";
import type { ComingReminder, NextReminder } from "../state/next-reminder.ts";
import type { NotificationPermission } from "../state/notices.ts";
import { pauseEverything } from "../state/pause.ts";
import "./jt-menu.ts";

const SEARCH_DEBOUNCE_MS = 150;
const MODELS_ITEM = "models";
const USAGE_ITEM = "usage";
const PAUSE_ITEM = "pause";
/// The Settings menu's Models choice: open the Models dialog.
export const OPEN_MODEL_SETTINGS = "open-model-settings";
/// The Settings menu's Usage choice: open the Usage dialog.
export const OPEN_USAGE = "open-usage";

/// The left side: Daily Context above the conversation list with its header controls.
@customElement("jt-left-panel")
export class JtLeftPanel extends LitElement {
  @property({ attribute: false }) list!: ConversationListState;
  @property({ attribute: false }) voice: VoiceSnapshot | null = null;
  /// What each conversation's delegated work is doing.
  @property({ attribute: false }) work: ReadonlyMap<string, WorkState> = new Map();
  /// What JT is doing now, in a word or two.
  @property({ attribute: false }) activity = "";
  @property({ attribute: false }) reminder: NextReminder["next"];
  /// The reminders still to come, for the mailbox.
  @property({ attribute: false }) comingReminders: readonly ComingReminder[] = [];
  /// Everything paused, or null while everything runs.
  @property({ attribute: false }) pause: Pause | null = null;
  /// A pause or resume asked for and not yet answered.
  @property({ attribute: false }) pauseSetting = false;
  /// What JT reported, the most recently changed first.
  @property({ attribute: false }) notices: readonly Notice[] = [];
  /// Whether JT.app may post notifications; null when it cannot post at all.
  @property({ attribute: false }) notificationPermission: NotificationPermission | null = null;
  /// Every delegation JT knows of, by id, for the mailbox's waiting items.
  @property({ attribute: false }) delegations: ReadonlyMap<string, Delegation> = new Map();
  /// Background requests whose answer is being sent, by `requestKey`.
  @property({ attribute: false }) answering: ReadonlySet<string> = new Set();
  /// The last removal from the mailbox can still be undone.
  @property({ attribute: false }) removalUndoable = false;
  /// What came of the last change in the mailbox that cannot be undone.
  @property({ attribute: false }) mailboxNote = "";
  @state() private mailboxOpen = false;
  /// The item the mailbox opens on.
  @state() private mailboxItem: string | null = null;
  @state() private searching = false;
  @state() private searchTerm = "";
  @state() private settingsMenu: { x: number; y: number } | null = null;
  private searchTimer: number | undefined;

  createRenderRoot() {
    return this;
  }

  /// Opens the mailbox, on one of its items when given.
  openMailbox(item: string | null = null): void {
    this.mailboxItem = item;
    this.mailboxOpen = true;
  }

  private closeMailbox(): void {
    if (!this.mailboxOpen) return;
    // The keyboard goes back to the tile only from the mailbox, not from what was clicked instead.
    const hadFocus = this.querySelector("jt-mailbox")?.contains(document.activeElement) ?? false;
    this.mailboxOpen = false;
    this.mailboxItem = null;
    if (hadFocus) this.querySelector<HTMLElement>(".context-mailbox")?.focus({ preventScroll: true });
  }

  private renderMailbox() {
    if (!this.mailboxOpen) return nothing;
    return html`<jt-mailbox .notices=${this.notices} .coming=${this.comingReminders} .permission=${this.notificationPermission}
      .delegations=${this.delegations} .answering=${this.answering} .undoable=${this.removalUndoable} .note=${this.mailboxNote}
      .shown=${this.mailboxItem} @close-mailbox=${this.closeMailbox}></jt-mailbox>`;
  }

  private onSearchInput(event: Event): void {
    this.searchTerm = (event.target as HTMLInputElement).value;
    window.clearTimeout(this.searchTimer);
    this.searchTimer = window.setTimeout(() => {
      this.dispatchEvent(new CustomEvent("search", { detail: this.searchTerm, bubbles: true }));
    }, SEARCH_DEBOUNCE_MS);
  }

  /// Shows the search field with the keyboard in it, or puts it away with its term.
  private toggleSearch(): void {
    this.searching = !this.searching;
    if (this.searching) {
      void this.updateComplete.then(() => this.querySelector<HTMLInputElement>(".sidebar-session-search__field")?.focus());
      return;
    }
    window.clearTimeout(this.searchTimer);
    if (this.searchTerm === "") return;
    this.searchTerm = "";
    this.dispatchEvent(new CustomEvent("search", { detail: "", bubbles: true }));
  }

  private toggleSettings(event: MouseEvent): void {
    if (this.settingsMenu) {
      this.settingsMenu = null;
      return;
    }
    const button = (event.currentTarget as HTMLElement).getBoundingClientRect();
    this.settingsMenu = { x: button.left, y: button.top - 4 };
  }

  private voiceSettings(): Pick<VoiceSnapshot, "microphone" | "inputMode" | "wakeWord" | "captions" | "drawingSounds"> {
    return {
      microphone: this.voice?.microphone ?? { selectedId: null, selectedName: null, devices: [] },
      inputMode: this.voice?.inputMode ?? "pushToTalk",
      wakeWord: this.voice?.wakeWord ?? false,
      captions: this.voice?.captions ?? true,
      drawingSounds: this.voice?.drawingSounds ?? true,
    };
  }

  private settingsItems() {
    return [
      { kind: "item" as const, id: MODELS_ITEM, label: "Models…", icon: icons.sliders },
      { kind: "item" as const, id: USAGE_ITEM, label: "Usage…", icon: icons.chart },
      // Always here; over Ongoing tasks only while something runs.
      this.pause
        ? { kind: "item" as const, id: PAUSE_ITEM, label: "Resume everything", icon: icons.play, disabled: this.pauseSetting }
        : { kind: "item" as const, id: PAUSE_ITEM, label: "Pause everything", icon: icons.pause, disabled: this.pauseSetting },
      { kind: "separator" as const },
      ...voiceMenuItems(this.voiceSettings()),
    ];
  }

  private renderSettingsMenu() {
    const menu = this.settingsMenu;
    if (!menu) return nothing;
    return html`<jt-menu
      .items=${this.settingsItems()}
      .anchor=${menu}
      .placement=${"top-start"}
      .label=${"Settings"}
      .onSelect=${(id: string) => {
        if (id === MODELS_ITEM) {
          this.dispatchEvent(new CustomEvent(OPEN_MODEL_SETTINGS, { bubbles: true }));
          return;
        }
        if (id === USAGE_ITEM) {
          this.dispatchEvent(new CustomEvent(OPEN_USAGE, { bubbles: true }));
          return;
        }
        if (id === PAUSE_ITEM) {
          pauseEverything(this, this.pause === null);
          return;
        }
        const message = voiceChoice(id, this.voiceSettings());
        if (message) {
          this.dispatchEvent(new CustomEvent(VOICE_MESSAGE, { detail: message, bubbles: true }));
        }
      }}
      .onClose=${() => {
        this.settingsMenu = null;
      }}
    ></jt-menu>`;
  }

  render() {
    const archived = this.list.showArchived;
    return html`
      <jt-context-card .activity=${this.activity} .reminder=${this.reminder}
        .unread=${this.notices.filter((notice) => !notice.read).length} .mailboxOpen=${this.mailboxOpen}
        @toggle-mailbox=${() => (this.mailboxOpen ? this.closeMailbox() : this.openMailbox())}></jt-context-card>
      <section class="hud-panel sidebar-sessions">
        <hud-frame></hud-frame>
        <div class="panel-head">
          <h2 class="panel-title">Conversations</h2>
          <button
            type="button"
            class="hud-icon sidebar-search-toggle"
            title="Search"
            aria-label="Search"
            aria-expanded=${String(this.searching)}
            @click=${this.toggleSearch}
          >
            ${icons.search}
          </button>
          <button
            type="button"
            class="hud-icon"
            title=${archived ? "Show active conversations" : "Show archived conversations"}
            aria-label=${archived ? "Show active conversations" : "Show archived conversations"}
            aria-pressed=${String(archived)}
            @click=${() => this.dispatchEvent(new CustomEvent("show-archived", { detail: !archived, bubbles: true }))}
          >
            ${icons.archive}
          </button>
          <button
            type="button"
            class="hud-cap sidebar-new-session"
            title="New conversation"
            aria-label="New conversation"
            @click=${() => this.dispatchEvent(new CustomEvent("new-conversation", { bubbles: true }))}
          >
            ${icons.plus}New
          </button>
        </div>
        ${this.searching ? html`<label class="sidebar-session-search">
          <span class="sidebar-session-search__icon" aria-hidden="true">${icons.search}</span>
          <input
            type="search"
            class="sidebar-session-search__field"
            placeholder=${archived ? "Search archived" : "Search"}
            aria-label="Search conversations"
            autocomplete="off"
            spellcheck="false"
            .value=${this.searchTerm}
            @input=${this.onSearchInput}
            @keydown=${(event: KeyboardEvent) => {
              if (event.key === "Escape") this.toggleSearch();
            }}
          />
        </label>` : nothing}
        <div class="sidebar-sessions__list">
          <jt-conversations .list=${this.list} .work=${this.work}></jt-conversations>
        </div>
        <div class="sidebar-footer-bar">
          <button
            type="button"
            class="sidebar-footer-bar__settings"
            aria-haspopup="menu"
            aria-expanded=${String(this.settingsMenu !== null)}
            @click=${this.toggleSettings}
          >
            <span class="hud-tile" aria-hidden="true">${icons.sliders}</span>
            <span>Settings</span>
          </button>
        </div>
        ${renderCollapseArrow("left")}
      </section>
      ${this.renderMailbox()}
      ${this.renderSettingsMenu()}
    `;
  }
}
