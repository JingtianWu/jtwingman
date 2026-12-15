import { html, LitElement, nothing } from "lit";
import { customElement, property, state } from "lit/decorators.js";
import { live } from "lit/directives/live.js";
import type { RequestId } from "../protocol/RequestId";
import type { CommandExecutionApprovalDecision } from "../protocol/v2/CommandExecutionApprovalDecision";
import type { Delegation } from "../protocol/v2/Delegation";
import type { DelegationRequest } from "../protocol/v2/DelegationRequest";
import type { DelegationRequestOption } from "../protocol/v2/DelegationRequestOption";
import type { DelegationRespondParams } from "../protocol/v2/DelegationRespondParams";
import type { ToolRequestUserInputQuestion } from "../protocol/v2/ToolRequestUserInputQuestion";
import type { ApprovalRequest } from "../state/approvals.ts";
import { draftOf } from "./jt-draft-review.ts";
import { executorName } from "./ongoing-tasks.ts";

export const APPROVAL_ANSWER = "approval-answer";

/// The reply to one request, sent as the JSON-RPC result.
export type ApprovalAnswer = { id: RequestId; result: unknown };

/// The user chose one of a background request's options; the page sends it as `delegation/respond`.
export const RESPOND_REQUEST = "respond-request";

export function respondToRequest(from: EventTarget, params: DelegationRespondParams): void {
  from.dispatchEvent(new CustomEvent<DelegationRespondParams>(RESPOND_REQUEST, { detail: params, bubbles: true }));
}

/// A request one of the conversation's background tasks waits on.
export type BackgroundRequest = { delegation: Delegation; request: DelegationRequest };

/// Names one background request while its answer is being sent.
export function requestKey(delegationId: string, requestId: string): string {
  return JSON.stringify([delegationId, requestId]);
}

/// The requests the conversation's background work waits on: the oldest work first, each task's
/// requests in its own order.
export function backgroundRequests(delegations: Iterable<Delegation>, threadId: string): BackgroundRequest[] {
  return [...delegations]
    .filter((delegation) => delegation.threadId === threadId && delegation.status === "waiting")
    .sort((a, b) => a.createdAt - b.createdAt || (a.id < b.id ? -1 : 1))
    .flatMap((delegation) => delegation.waitingFor.map((request) => ({ delegation, request })));
}

/// An option's look: green allows, red rejects, and any other choice is plain.
function optionClass(option: DelegationRequestOption): string {
  switch (option.kind) {
    case "allowOnce":
    case "allowAlways":
      return "approval__action approval__action--allow";
    case "rejectOnce":
    case "rejectAlways":
      return "approval__action approval__action--deny";
    case "other":
      return "approval__action";
  }
}

/// Answers on a click but the second of a double click, which may land on the request after the one
/// it meant.
function oneClick(answer: () => void) {
  return (event: MouseEvent) => {
    if (event.detail <= 1) answer();
  };
}

/// One button per option the request offers, in its order: only these can answer it. All are
/// disabled while an answer is being sent.
export function renderRequestOptions(
  request: DelegationRequest,
  busy: boolean,
  choose: (option: DelegationRequestOption) => void,
) {
  return html`<div class="approval__actions" role="group" aria-label=${request.title}>
    ${request.options.map((option) => html`<button type="button"
      class=${optionClass(option)}
      ?disabled=${busy}
      @click=${oneClick(() => choose(option))}>${option.name}</button>`)}
  </div>`;
}

const DEFAULT_COMMAND_DECISIONS: CommandExecutionApprovalDecision[] = ["accept", "decline"];

function decisionLabel(decision: CommandExecutionApprovalDecision): string {
  if (typeof decision === "object") {
    if ("acceptWithExecpolicyAmendment" in decision) {
      return `Always allow ${decision.acceptWithExecpolicyAmendment.execpolicy_amendment.join(" ")}`;
    }
    const amendment = decision.applyNetworkPolicyAmendment.network_policy_amendment;
    return amendment.action === "allow" ? `Always allow ${amendment.host}` : `Always deny ${amendment.host}`;
  }
  switch (decision) {
    case "accept": return "Allow once";
    case "acceptForSession": return "Allow for this session";
    case "decline": return "Deny";
    case "cancel": return "Deny and stop";
  }
}

function isAllow(decision: CommandExecutionApprovalDecision): boolean {
  return decision !== "decline" && decision !== "cancel" &&
    !(typeof decision === "object" && "applyNetworkPolicyAmendment" in decision &&
      decision.applyNetworkPolicyAmendment.network_policy_amendment.action === "deny");
}

function title(request: ApprovalRequest): string {
  switch (request.method) {
    case "item/commandExecution/requestApproval":
      if (request.params.kind === "writeStdin") return "Send input to a running command?";
      return request.params.networkApprovalContext ? "Allow network access?" : "Run this command?";
    case "item/fileChange/requestApproval": return "Apply these file changes?";
    case "item/permissions/requestApproval": return "Grant more permissions?";
    case "item/tool/requestUserInput":
      return request.params.questions[0]?.header || "JT has a question";
  }
}

/// One pending request for the conversation on screen, answered in place: the backend's own
/// requests first, then what the conversation's background work waits on.
@customElement("jt-approval")
export class JtApproval extends LitElement {
  @property({ attribute: false }) request: ApprovalRequest | null = null;
  /// The conversation's background requests, shown once no request of the backend's waits.
  @property({ attribute: false }) background: readonly BackgroundRequest[] = [];
  /// Background requests whose answer is being sent, by `requestKey`.
  @property({ attribute: false }) answering: ReadonlySet<string> = new Set();
  /// All requests waiting in this conversation, this one included.
  @property({ attribute: false }) pendingCount = 0;
  @state() private answers: Record<string, string[]> = {};
  @state() private busy = false;
  private shownId: RequestId | null = null;

  createRenderRoot() {
    return this;
  }

  protected willUpdate(): void {
    // A new request starts with no answers chosen and nothing in flight.
    if (this.request?.id !== this.shownId) {
      this.shownId = this.request?.id ?? null;
      this.answers = {};
      this.busy = false;
    }
  }

  private answer(result: unknown): void {
    if (!this.request || this.busy) return;
    this.busy = true;
    this.dispatchEvent(new CustomEvent<ApprovalAnswer>(APPROVAL_ANSWER, {
      detail: { id: this.request.id, result },
      bubbles: true,
    }));
  }

  private renderDecisions(decisions: CommandExecutionApprovalDecision[]) {
    return html`<div class="approval__actions">
      ${decisions.map((decision) => html`<button type="button"
        class="approval__action ${isAllow(decision) ? "approval__action--allow" : "approval__action--deny"}"
        ?disabled=${this.busy}
        @click=${oneClick(() => this.answer({ decision }))}>${decisionLabel(decision)}</button>`)}
    </div>`;
  }

  private renderBody(request: ApprovalRequest) {
    switch (request.method) {
      case "item/commandExecution/requestApproval": {
        const { command, cwd, reason, networkApprovalContext, availableDecisions, additionalPermissions } = request.params;
        return html`
          ${command ? html`<div class="approval__command">${command}</div>` : nothing}
          ${networkApprovalContext ? html`<div class="approval__meta">${networkApprovalContext.protocol} ${networkApprovalContext.host}</div>` : nothing}
          ${cwd ? html`<div class="approval__meta">in ${cwd}</div>` : nothing}
          ${reason ? html`<div class="approval__reason">${reason}</div>` : nothing}
          ${additionalPermissions ? html`<div class="approval__command">Additional permissions: ${JSON.stringify(additionalPermissions)}</div>` : nothing}
          ${this.renderDecisions(availableDecisions ?? DEFAULT_COMMAND_DECISIONS)}`;
      }
      case "item/fileChange/requestApproval": {
        const { reason, grantRoot } = request.params;
        return html`
          ${grantRoot ? html`<div class="approval__meta">writes under ${grantRoot}</div>` : nothing}
          ${reason ? html`<div class="approval__reason">${reason}</div>` : nothing}
          ${this.renderDecisions(["accept", "acceptForSession", "decline"])}`;
      }
      case "item/permissions/requestApproval": {
        const { permissions, reason, cwd } = request.params;
        const granted = {
          ...(permissions.network ? { network: permissions.network } : {}),
          ...(permissions.fileSystem ? { fileSystem: permissions.fileSystem } : {}),
        };
        return html`
          <div class="approval__command">${JSON.stringify(granted)}</div>
          <div class="approval__meta">in ${cwd}</div>
          ${reason ? html`<div class="approval__reason">${reason}</div>` : nothing}
          <div class="approval__actions">
            <button type="button" class="approval__action approval__action--allow" ?disabled=${this.busy}
              @click=${oneClick(() => this.answer({ permissions: granted, scope: "turn" }))}>Allow for this turn</button>
            <button type="button" class="approval__action approval__action--allow" ?disabled=${this.busy}
              @click=${oneClick(() => this.answer({ permissions: granted, scope: "session" }))}>Allow for this session</button>
            <button type="button" class="approval__action approval__action--deny" ?disabled=${this.busy}
              @click=${oneClick(() => this.answer({ permissions: {}, scope: "turn" }))}>Deny</button>
          </div>`;
      }
      case "item/tool/requestUserInput":
        return this.renderQuestions(request.params.questions);
    }
  }

  private renderQuestions(questions: ToolRequestUserInputQuestion[]) {
    const reply = () => ({
      answers: Object.fromEntries(Object.entries(this.answers).map(([id, answers]) => [id, { answers }])),
    });
    // One question with fixed options is answered by choosing one.
    const immediate = questions.length === 1 && !questions[0].isOther && (questions[0].options?.length ?? 0) > 0;
    const choose = (question: ToolRequestUserInputQuestion, label: string) => {
      this.answers = { ...this.answers, [question.id]: [label] };
      if (immediate) this.answer(reply());
    };
    const complete = questions.every((question) => (this.answers[question.id]?.[0] ?? "") !== "");
    return html`
      ${questions.map((question) => html`<div class="approval__question">
        <div class="approval__reason">${question.question}</div>
        ${question.options?.length ? html`<div class="approval__actions">
          ${question.options.map((option) => html`<button type="button"
            class=${this.answers[question.id]?.[0] === option.label ? "approval__action approval__action--chosen" : "approval__action"}
            title=${option.description}
            ?disabled=${this.busy}
            @click=${oneClick(() => choose(question, option.label))}>${option.label}</button>`)}
        </div>` : nothing}
        ${question.isOther || !question.options?.length ? html`<input class="approval__input"
          type=${question.isSecret ? "password" : "text"}
          .value=${live(this.answers[question.id]?.[0] ?? "")}
          aria-label=${question.question}
          ?disabled=${this.busy}
          @input=${(event: Event) => {
            this.answers = { ...this.answers, [question.id]: [(event.target as HTMLInputElement).value] };
          }}>` : nothing}
      </div>`)}
      ${immediate ? nothing : html`<div class="approval__actions">
        <button type="button" class="approval__action approval__action--allow"
          ?disabled=${this.busy || !complete}
          @click=${oneClick(() => this.answer(reply()))}>Send</button>
      </div>`}`;
  }

  private renderQueue() {
    return this.pendingCount > 1 ? html`<div class="approval__queue">${this.pendingCount} waiting</div>` : nothing;
  }

  private renderBackground({ delegation, request }: BackgroundRequest) {
    const busy = this.answering.has(requestKey(delegation.id, request.id));
    return html`<div class="approval" role="group" aria-label=${request.title}>
      <div class="approval__header">
        <div class="approval__title">${request.title}</div>
        ${this.renderQueue()}
      </div>
      <div class="approval__meta">${executorName(delegation.executor)} · ${delegation.instruction}</div>
      ${draftOf(delegation, request)
        ? html`<jt-draft-review .delegation=${delegation} .busy=${busy} .answer=${(optionId: string, draftHash: string) =>
            respondToRequest(this, { id: delegation.id, requestId: request.id, optionId, draftHash })}></jt-draft-review>`
        : renderRequestOptions(request, busy, (option) =>
            respondToRequest(this, { id: delegation.id, requestId: request.id, optionId: option.id }))}
    </div>`;
  }

  render() {
    const request = this.request;
    if (!request) {
      const background = this.background[0];
      return background ? this.renderBackground(background) : nothing;
    }
    return html`<div class="approval" role="group" aria-label=${title(request)}>
      <div class="approval__header">
        <div class="approval__title">${title(request)}</div>
        ${this.renderQueue()}
      </div>
      ${this.renderBody(request)}
    </div>`;
  }
}
