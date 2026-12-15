import { html, LitElement, nothing, type PropertyValues } from "lit";
import { customElement, property, state } from "lit/decorators.js";
import type { Delegation } from "../protocol/v2/Delegation";
import type { DelegationDraft } from "../protocol/v2/DelegationDraft";
import type { DelegationRequest } from "../protocol/v2/DelegationRequest";

/// How long a draft is shown before its buttons work: a second click meant for the draft before it
/// must not answer this one.
const SETTLE_MS = 800;

/// The draft `request` of `delegation` asks the user to approve, if it asks for one.
export function draftOf(delegation: Delegation, request: DelegationRequest): DelegationDraft | null {
  const draft = delegation.waitingDraft;
  return draft?.requestId === request.id ? draft : null;
}

/// The content a waiting request asks the user to approve, whole: where it goes, each part's exact
/// text and when the review expires. It is the agent's words, shown to read.
function renderDraft(draft: DelegationDraft) {
  const expires = new Date(draft.expiresAt * 1000);
  return html`<div class="task-view__draft" role="group" aria-label="The agent's draft">
    <div class="task-view__draft-target">Draft ${draft.kind} for <span class="task-view__draft-to">${draft.target}</span></div>
    ${draft.fields.map((field) => html`<div class="task-view__draft-field">
      <div class="task-view__draft-name">${field.name}</div>
      <div class="task-view__draft-value">${field.value}</div>
    </div>`)}
    <div class="task-view__draft-expiry">Review expires at <time datetime=${expires.toISOString()}>${
      expires.toLocaleTimeString([], { hour: "numeric", minute: "2-digit" })}</time></div>
  </div>`;
}

/// A draft under review: the whole of it, then Approve and Reject under its last line, so that
/// approving it means having come past all of it. An answer names the draft shown by its hash; the
/// backend takes it only for that content, once, until the review expires. To change a draft the
/// user tells JT, and a new one comes back.
@customElement("jt-draft-review")
export class JtDraftReview extends LitElement {
  @property({ attribute: false }) delegation!: Delegation;
  /// An answer is being sent.
  @property({ attribute: false }) busy = false;
  /// Sends the user's answer to the draft with this hash; null where it can only be read.
  @property({ attribute: false }) answer: ((optionId: string, draftHash: string) => void) | null = null;
  @state() private settled = false;
  private shown = "";
  private timer: number | undefined;

  createRenderRoot() {
    return this;
  }

  disconnectedCallback(): void {
    super.disconnectedCallback();
    window.clearTimeout(this.timer);
    this.shown = "";
  }

  protected willUpdate(_changed: PropertyValues<this>): void {
    const draft = this.delegation.waitingDraft;
    const shown = draft ? `${draft.requestId} ${draft.hash}` : "";
    if (shown === this.shown) return;
    this.shown = shown;
    this.settled = false;
    window.clearTimeout(this.timer);
    this.timer = window.setTimeout(() => {
      this.settled = true;
    }, SETTLE_MS);
  }

  render() {
    const draft = this.delegation.waitingDraft;
    const request = this.delegation.waitingFor.find(({ id }) => id === draft?.requestId);
    if (!draft || !request) return nothing;
    const { answer } = this;
    // Approved once or not at all: nothing here lets more than this draft through.
    const approve = request.options.find(({ kind }) => kind === "allowOnce");
    const reject = request.options.find(({ kind }) => kind === "rejectOnce");
    const button = (option: typeof approve, label: string, look: string) => option && answer
      ? html`<button type="button" class="approval__action ${look}" ?disabled=${this.busy || !this.settled}
          @click=${(event: MouseEvent) => {
            // Not the second click of a double click, nor one that came before the draft settled.
            if (event.detail > 1 || this.busy || !this.settled) return;
            answer(option.id, draft.hash);
          }}>${label}</button>`
      : nothing;
    return html`
      ${renderDraft(draft)}
      ${answer
        ? html`<p class="draft-review__how">To change it, tell JT what to change. A new draft comes back.</p>
            <div class="approval__actions" role="group" aria-label=${request.title}>
              ${button(approve, "Approve", "approval__action--allow")}
              ${button(reject, "Reject", "approval__action--deny")}
            </div>`
        : nothing}
    `;
  }
}
