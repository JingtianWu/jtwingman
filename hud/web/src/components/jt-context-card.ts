import { html, LitElement, nothing } from "lit";
import { customElement, property, state } from "lit/decorators.js";
import { icons } from "../lib/icons.ts";
import { clockTime, shortUpcoming } from "../lib/short-time.ts";
import { PRESENTATION_CHANGED } from "../menus/menu-surface.ts";
import type { HudPresentation } from "../presentation.ts";
import type { NextReminder } from "../state/next-reminder.ts";
import "./hud-frame.ts";

/// The mailbox tile was clicked: the mailbox opens or closes.
export const TOGGLE_MAILBOX = "toggle-mailbox";

/// Daily Context: the date, a running clock, what JT is doing now, the next reminder, and the
/// mailbox with how many items are new. The clock stops while the HUD is collapsed.
@customElement("jt-context-card")
export class JtContextCard extends LitElement {
  /// What JT is doing now, in a word or two.
  @property({ attribute: false }) activity = "";
  /// Null when no reminder is set; undefined leaves the line out.
  @property({ attribute: false }) reminder: NextReminder["next"];
  @property({ attribute: false }) unread = 0;
  @property({ attribute: false }) mailboxOpen = false;
  @state() private now = new Date();
  private timer: number | undefined;

  createRenderRoot() {
    return this;
  }

  connectedCallback(): void {
    super.connectedCallback();
    document.addEventListener(PRESENTATION_CHANGED, this.onPresentation);
    if (document.body.dataset.panelsOpen === "true") this.tick();
  }

  disconnectedCallback(): void {
    super.disconnectedCallback();
    document.removeEventListener(PRESENTATION_CHANGED, this.onPresentation);
    window.clearTimeout(this.timer);
  }

  private onPresentation = (event: Event): void => {
    window.clearTimeout(this.timer);
    if ((event as CustomEvent<HudPresentation>).detail.panelsOpen) this.tick();
  };

  /// Shows the time and comes back as the next second begins.
  private tick(): void {
    this.now = new Date();
    this.timer = window.setTimeout(() => this.tick(), 1000 - this.now.getMilliseconds());
  }

  private renderReminder() {
    const { reminder } = this;
    if (reminder === undefined) return nothing;
    const next = reminder && reminder.nextRunAt !== null
      ? { name: reminder.name, when: shortUpcoming(reminder.nextRunAt, this.now) }
      : null;
    return html`<div class="context-line context-line--reminder" title=${next ? `Next reminder: ${next.name}, ${next.when}` : nothing}>
      ${icons.bell}
      ${next
        ? html`<span class="context-line__text">${next.name}</span><span class="context-line__when">${next.when}</span>`
        : html`<span class="context-line__text">No reminders</span>`}
    </div>`;
  }

  render() {
    const { now, unread } = this;
    const part = (options: Intl.DateTimeFormatOptions) => now.toLocaleDateString("en-US", options);
    const clock = `${clockTime(now).padStart(5, "0")}:${String(now.getSeconds()).padStart(2, "0")}`;
    return html`
      <section class="hud-panel context-card" aria-label="Daily context">
        <hud-frame shape="context"></hud-frame>
        <div class="panel-head"><h2 class="panel-title">Daily context</h2></div>
        <div class="context-day">
          <time class="context-date" datetime=${now.toDateString()}>
            <span class="context-date__month">${part({ month: "long" })}</span>
            <span class="context-date__day">${now.getDate()}</span>
            <span class="context-date__weekday">${part({ weekday: "long" })}</span>
          </time>
          <div class="context-now">
            <div class="hud-label">Time</div>
            <div class="context-time">${clock}</div>
            <div class="context-line context-line--activity">${icons.microphone}<span
              class="context-line__text">${this.activity}</span></div>
            ${this.renderReminder()}
          </div>
        </div>
        <button
          type="button"
          class="hud-tile context-mailbox"
          title="Mailbox"
          aria-label=${unread > 0 ? `Mailbox, ${unread} unread` : "Mailbox"}
          aria-haspopup="dialog"
          aria-expanded=${String(this.mailboxOpen)}
          @click=${() => this.dispatchEvent(new CustomEvent(TOGGLE_MAILBOX, { bubbles: true }))}
        >
          ${icons.mail}
          ${unread > 0 ? html`<span class="context-mailbox__count" aria-hidden="true">${unread > 99 ? "99+" : unread}</span>` : nothing}
        </button>
      </section>
    `;
  }
}
