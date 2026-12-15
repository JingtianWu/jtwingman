import { html, nothing } from "lit";
import { repeat } from "lit/directives/repeat.js";
import { icons } from "../lib/icons.ts";
import type { Delegation } from "../protocol/v2/Delegation";
import type { DelegationControlAction } from "../protocol/v2/DelegationControlAction";

const EXECUTORS: Record<string, string> = {
  codex: "Codex", claude: "Claude Code", gemini: "Gemini CLI", browser_use: "Browser", computer_use: "Computer",
};

const STATES: Record<Delegation["status"], string> = {
  starting: "Starting",
  running: "Working",
  waiting: "Waiting for you",
  paused: "Paused",
  interrupted: "Interrupted",
  idle: "Done",
  stopped: "Stopped",
  failed: "Failed",
};

/// A task's row or card was clicked: its view opens. The detail is the delegation's id.
export const OPEN_TASK = "open-task";

/// Asks for the task's view from an element in the page.
export function openTask(from: EventTarget, id: string): void {
  from.dispatchEvent(new CustomEvent(OPEN_TASK, { detail: id, bubbles: true, composed: true }));
}

/// A control given from a task's row, such as handing control back. The detail is a
/// `TaskControlRequest`.
export const CONTROL_TASK = "control-task";

/// A control of task `id`, given while it read `expectedStatus`.
export type TaskControlRequest = {
  id: string;
  action: DelegationControlAction;
  expectedStatus: Delegation["status"];
};

/// Asks for a control of a task from an element in the page.
export function controlTask(from: EventTarget, request: TaskControlRequest): void {
  from.dispatchEvent(new CustomEvent(CONTROL_TASK, { detail: request, bubbles: true, composed: true }));
}

/// Work in progress: what JT does, or what waits to go on.
const LIVE: ReadonlySet<Delegation["status"]> = new Set(["starting", "running", "waiting", "paused"]);
/// What JT's agent is doing now.
const WORKING: ReadonlySet<Delegation["status"]> = new Set(["starting", "running", "waiting"]);

/// Whether the user holds control of the task's work in progress.
export function userHasControl(delegation: Delegation): boolean {
  return delegation.holder === "user" && LIVE.has(delegation.status);
}

/// How the task stands, as its row, view and watch say it: who has control while the user holds
/// it, and that the agent looks again first after the user handed it back.
export function delegationStateLabel(delegation: Delegation): string {
  if (userHasControl(delegation)) return "You have control";
  // The flag can outlast the work; it means something only while the agent works.
  if (delegation.resumeObservationRequired && WORKING.has(delegation.status)) return "Looking again first";
  return STATES[delegation.status];
}

/// "Hand back" for a task the user holds: JT's agent goes on, looking again first.
export function renderHandBackButton(delegation: Delegation, className: string) {
  if (!userHasControl(delegation)) return nothing;
  return html`<button type="button" class=${className}
    @click=${(event: Event) => {
      // The row opens the task's view; this control only hands it back.
      event.stopPropagation();
      controlTask(event.currentTarget!, {
        id: delegation.id,
        action: "release",
        expectedStatus: delegation.status,
      });
    }}
    @keydown=${(event: KeyboardEvent) => event.stopPropagation()}>
    ${icons.play}Hand back
  </button>`;
}

export function executorName(executor: string): string {
  return EXECUTORS[executor] ?? executor;
}

export function taskStateLabel(status: Delegation["status"]): string {
  return STATES[status];
}

/// How a row says where its task stands, in a word or two.
function rowState(delegation: Delegation): string {
  if (delegation.status === "waiting" && !userHasControl(delegation)) return "Needs you";
  if (delegation.status === "idle") return "Complete";
  return delegationStateLabel(delegation);
}

/// A row's last words: what the agent just said while it works, or why the work failed.
function rowWords(delegation: Delegation): string | null {
  switch (delegation.status) {
    case "starting":
    case "running":
    case "paused":
      return delegation.lastMessage;
    case "failed":
      return delegation.lastError;
    case "waiting":
    case "interrupted":
    case "idle":
    case "stopped":
      return null;
  }
}

/// The end of a row: a check once the work is complete; otherwise the state's dot, which gives way
/// to Stop under the pointer while JT works.
function renderMark(delegation: Delegation) {
  if (delegation.status === "idle") return html`<span class="task__mark task__mark--done">${icons.check}</span>`;
  const stoppable = delegation.status === "starting" || delegation.status === "running";
  return html`<span class="task__mark">
    <i class="task__dot"></i>
    ${stoppable ? html`<button type="button" class="task__stop" title="Stop" aria-label=${`Stop: ${delegation.instruction}`}
      @click=${(event: Event) => {
        event.stopPropagation();
        controlTask(event.currentTarget!, { id: delegation.id, action: "stop", expectedStatus: delegation.status });
      }}
      @keydown=${(event: KeyboardEvent) => event.stopPropagation()}>${icons.x}</button>` : nothing}
  </span>`;
}

/// Ongoing tasks: one row per task, with a line that moves while JT works, its state, and the
/// executor's latest words. A click opens the task's view; a task the user holds offers "Hand back".
export function renderOngoingTasks(delegations: readonly Delegation[]) {
  return html`<ul class="task-list">
    ${repeat(delegations, (delegation) => delegation.id, (delegation) => {
      const said = rowWords(delegation);
      const held = userHasControl(delegation);
      return html`<li class="hud-row task task--${delegation.status} ${held ? "task--held" : ""}" role="button" tabindex="0"
        @click=${(event: Event) => openTask(event.currentTarget!, delegation.id)}
        @keydown=${(event: KeyboardEvent) => {
          if (event.key !== "Enter" && event.key !== " ") return;
          event.preventDefault();
          openTask(event.currentTarget!, delegation.id);
        }}>
        <div class="task__line">
          <span class="task__work" title=${delegation.instruction}>${executorName(delegation.executor)}: ${delegation.instruction}</span>
          ${held ? nothing : html`<span class="task__rail" aria-hidden="true"></span>`}
          <span class="task__state">${rowState(delegation)}</span>
          ${held ? renderHandBackButton(delegation, "btn btn--xs task__hand-back") : renderMark(delegation)}
        </div>
        ${said ? html`<div class="task__said" title=${said}>${said}</div>` : nothing}
      </li>`;
    })}
  </ul>`;
}
