import { html, LitElement, nothing } from "lit";
import { customElement, property } from "lit/decorators.js";
import type { AttachmentLimits } from "../attachments/attachment-types.ts";
import type { ApprovalRequest } from "../state/approvals.ts";
import type { Delegation } from "../protocol/v2/Delegation";
import type { Pause } from "../protocol/v2/Pause";
import { icons } from "../lib/icons.ts";
import { pauseEverything, pausedSince } from "../state/pause.ts";
import type { Row } from "../state/conversation.ts";
import type { LocalImage, PendingMessage } from "../state/pending-messages.ts";
import { VOICE_MESSAGE, type VoiceNotice } from "../voice.ts";
import { renderCollapseArrow } from "./collapse-arrow.ts";
import "./hud-frame.ts";
import { renderOngoingTasks } from "./ongoing-tasks.ts";
import "./jt-approval.ts";
import type { BackgroundRequest } from "./jt-approval.ts";
import "./jt-chat.ts";
import "./jt-composer.ts";
import type { PermissionState } from "./jt-composer.ts";

/// The calls a pending request waits on, by the item each request names.
function waitingItems(approvals: readonly ApprovalRequest[]): ReadonlySet<string> {
  return new Set(approvals.flatMap((request) => ("itemId" in request.params ? [request.params.itemId] : [])));
}

@customElement("jt-right-panel")
export class JtRightPanel extends LitElement {
  @property({ attribute: false }) rows: Row[] = [];
  @property({ attribute: false }) pending: readonly PendingMessage[] = [];
  @property({ attribute: false }) localImages: (clientId: string) => LocalImage[] | undefined = () => undefined;
  @property({ attribute: false }) attachmentLimits?: AttachmentLimits;
  @property({ attribute: false }) hasOlder = false;
  @property({ attribute: false }) loadingOlder = false;
  @property({ attribute: false }) status = "";
  /// A connection problem; the page decides whether Retry can act.
  @property({ attribute: false }) recovery: { message: string; retry: boolean } | null = null;
  /// A voice problem, shown in place of the status while it lasts.
  @property({ attribute: false }) notice: VoiceNotice | null = null;
  @property({ attribute: false }) ready = false;
  @property({ attribute: false }) permission: PermissionState | null = null;
  /// This conversation's requests waiting for the user, oldest first.
  @property({ attribute: false }) approvals: readonly ApprovalRequest[] = [];
  /// What this conversation's background work waits on, oldest work first.
  @property({ attribute: false }) backgroundRequests: readonly BackgroundRequest[] = [];
  /// Background requests whose answer is being sent, by `requestKey`.
  @property({ attribute: false }) answering: ReadonlySet<string> = new Set();
  /// What Ongoing tasks lists, in its order: open work, then work that just ended.
  @property({ attribute: false }) tasks: readonly Delegation[] = [];
  /// Every delegation JT knows of, by id, for the chat's task cards.
  @property({ attribute: false }) delegations: ReadonlyMap<string, Delegation> = new Map();
  /// Everything paused, or null while everything runs.
  @property({ attribute: false }) pause: Pause | null = null;
  /// A pause or resume asked for and not yet answered.
  @property({ attribute: false }) pauseSetting = false;

  createRenderRoot() {
    return this;
  }

  private renderStatus() {
    const notice = this.notice;
    if (!notice) {
      if (this.recovery) return nothing;
      // While JT is connected there is nothing to say: only assistive technology reads it.
      const quiet = this.status === "" || this.status === "connected";
      return html`<div class="status ${quiet ? "sr-only" : ""}">${this.status}</div>`;
    }
    const action = notice.action;
    return html`<div class="status status--problem" role="status">
      <span>${notice.message}</span>
      ${action
        ? html`<button type="button" class="btn btn--xs status__action" @click=${() =>
            this.dispatchEvent(new CustomEvent(VOICE_MESSAGE, { detail: action.message, bubbles: true }))
          }>${action.label}</button>`
        : nothing}
    </div>`;
  }

  /// "Pause everything" in the Ongoing tasks header, "Resume everything" while paused.
  private renderPauseControl() {
    const paused = this.pause !== null;
    const label = paused ? "Resume everything" : "Pause everything";
    return html`<button type="button" class="hud-icon tasks__pause" title=${label} ?disabled=${this.pauseSetting}
      @click=${(event: Event) => pauseEverything(event.currentTarget!, !paused)}>
      ${paused ? icons.play : icons.pause}<span class="sr-only">${label}</span>
    </button>`;
  }

  /// Ongoing tasks, always there across from Daily Context; its control only with something to
  /// pause or resume.
  private renderTasks() {
    const working = this.tasks.length > 0;
    return html`<section class="hud-panel tasks">
      <hud-frame></hud-frame>
      <div class="panel-head">
        <h2 class="panel-title">Ongoing tasks</h2>
        ${working || this.pause ? this.renderPauseControl() : nothing}
      </div>
      ${this.pause ? html`<div class="tasks__paused" role="status">${pausedSince(this.pause)}</div>` : nothing}
      ${working ? renderOngoingTasks(this.tasks) : html`<div class="tasks__empty">No ongoing tasks</div>`}
    </section>`;
  }

  render() {
    return html`
      ${this.renderTasks()}
      <section class="hud-panel chat-section">
        <hud-frame></hud-frame>
        <div class="panel-head"><h2 class="panel-title">Chat</h2></div>
        ${this.recovery ? html`<div class="status status--problem" role="status">
          <span>${this.recovery.message}</span>
          ${this.recovery.retry ? html`<button type="button" class="btn btn--xs status__action" @click=${() =>
            this.dispatchEvent(new CustomEvent("retry-realtime", { bubbles: true }))}>Retry</button>` : nothing}
        </div>` : nothing}
        ${this.renderStatus()}
        <jt-chat
          .rows=${this.rows}
          .pending=${this.pending}
          .localImages=${this.localImages}
          .hasOlder=${this.hasOlder}
          .loadingOlder=${this.loadingOlder}
          .ready=${this.ready}
          .waitingItems=${waitingItems(this.approvals)}
          .delegations=${this.delegations}
        ></jt-chat>
        <jt-approval .request=${this.approvals[0] ?? null} .background=${this.backgroundRequests}
          .answering=${this.answering}
          .pendingCount=${this.approvals.length + this.backgroundRequests.length}></jt-approval>
        <jt-composer .ready=${this.ready} .attachmentLimits=${this.attachmentLimits}
          .permission=${this.permission}></jt-composer>
        ${renderCollapseArrow("right")}
      </section>
    `;
  }
}
