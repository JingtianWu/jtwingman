import { html, nothing, type TemplateResult } from "lit";
import { repeat } from "lit/directives/repeat.js";
import { icons } from "../lib/icons.ts";
import { renderModalDialog } from "../lib/modal-dialog.ts";
import { withPromiseModalHost } from "../lib/promise-modal-host.ts";
import type { ServerNotification } from "../protocol/ServerNotification";
import type { Delegation } from "../protocol/v2/Delegation";
import type { DelegationAction } from "../protocol/v2/DelegationAction";
import type { DelegationControlAction } from "../protocol/v2/DelegationControlAction";
import type { DelegationControlParams } from "../protocol/v2/DelegationControlParams";
import type { DelegationControlResponse } from "../protocol/v2/DelegationControlResponse";
import type { DelegationGoal } from "../protocol/v2/DelegationGoal";
import type { DelegationPlanStep } from "../protocol/v2/DelegationPlanStep";
import type { DelegationReadParams } from "../protocol/v2/DelegationReadParams";
import type { DelegationReadResponse } from "../protocol/v2/DelegationReadResponse";
import type { DelegationRespondParams } from "../protocol/v2/DelegationRespondParams";
import type { DelegationRespondResponse } from "../protocol/v2/DelegationRespondResponse";
import { isFinished, TaskDetail } from "../state/delegations.ts";
import { renderRequestOptions } from "./jt-approval.ts";
import { draftOf } from "./jt-draft-review.ts";
import { delegationStateLabel, executorName, userHasControl } from "./ongoing-tasks.ts";

const STEP_STATES: Record<DelegationPlanStep["state"], string> = {
  pending: "Pending",
  running: "Under way",
  done: "Done",
};

const OUTCOMES: Record<DelegationAction["outcome"], { icon: TemplateResult; label: string }> = {
  running: { icon: icons.moreHorizontal, label: "Under way" },
  succeeded: { icon: icons.check, label: "Succeeded" },
  failed: { icon: icons.x, label: "Failed" },
  unknown: { icon: icons.circle, label: "Unknown" },
};

/// Where a goal stands, in the words of the goal's end in the mailbox.
const GOAL_STATES: Record<DelegationGoal["status"], string> = {
  active: "Active",
  paused: "Paused",
  blocked: "Blocked",
  usageLimited: "Out of usage",
  budgetLimited: "Out of budget",
  complete: "Met",
};

/// A token count in a few characters: 950, 63.9K, 1.25M.
function formatTokens(value: number): string {
  const tokens = Math.max(0, value);
  if (tokens < 1_000) return String(tokens);
  const [scaled, suffix] =
    tokens >= 1e12 ? [tokens / 1e12, "T"]
    : tokens >= 1e9 ? [tokens / 1e9, "B"]
    : tokens >= 1e6 ? [tokens / 1e6, "M"]
    : [tokens / 1e3, "K"];
  const decimals = scaled < 10 ? 2 : scaled < 100 ? 1 : 0;
  let formatted = scaled.toFixed(decimals);
  if (formatted.includes(".")) formatted = formatted.replace(/0+$/, "").replace(/\.$/, "");
  return `${formatted}${suffix}`;
}

/// Time a goal has run, in its largest units: 59s, 30m, 1h 30m, 2d 23h 42m.
function formatGoalTime(seconds: number): string {
  const total = Math.max(0, Math.floor(seconds));
  if (total < 60) return `${total}s`;
  const minutes = Math.floor(total / 60);
  if (minutes < 60) return `${minutes}m`;
  const hours = Math.floor(minutes / 60);
  const restMinutes = minutes % 60;
  if (hours >= 24) return `${Math.floor(hours / 24)}d ${hours % 24}h ${restMinutes}m`;
  return restMinutes === 0 ? `${hours}h` : `${hours}h ${restMinutes}m`;
}

/// A control the user can give the task.
export type TaskControl = { action: DelegationControlAction; label: string; icon: TemplateResult };

/// The user takes over what the agent acts on: it pauses before its next action.
const TAKE_CONTROL: TaskControl = { action: "take", label: "Take control", icon: icons.edit };
/// The user gives it back: the agent looks again before it acts.
const HAND_BACK: TaskControl = { action: "release", label: "Hand back", icon: icons.play };

/// JT's own background agents, which run inside JT.
const JT_AGENTS: ReadonlySet<string> = new Set(["computer_use", "browser_use"]);
/// Work in progress, which has something the user can take over.
const IN_PROGRESS: ReadonlySet<Delegation["status"]> = new Set(["starting", "running", "waiting", "paused"]);

/// Whether `delegation` is a task of JT's own background agents: their sessions end with JT, so
/// their interrupted work can only be run again.
function runsInsideJt(delegation: Delegation): boolean {
  return JT_AGENTS.has(delegation.executor);
}

/// Whether the user can take over `delegation` now: a task of JT's own background agents in
/// progress that its agent holds.
function canTakeControl(delegation: Delegation): boolean {
  return runsInsideJt(delegation) && IN_PROGRESS.has(delegation.status) && delegation.holder === "agent";
}

/// Whether the task is a goal JT drives that it ended blocked: the user can resume the same goal.
function goalEndedBlocked(delegation: Delegation): boolean {
  return delegation.goal?.status === "blocked" && delegation.goal.turnsUsed != null;
}

/// The controls the task's state allows, as JT's runtime allows them: pause while it works, resume
/// paused or interrupted work and a goal JT ended blocked, retry failed or interrupted work, stop
/// work that has not ended.
/// Retry reads "Retry after review" while an action's outcome is unknown: it may have happened.
/// JT's own background agents can also be taken over by the user, who then hands them back; while
/// the user holds control, handing back is how the work goes on.
export function taskControls(delegation: Delegation, actions: readonly DelegationAction[]): TaskControl[] {
  const pause: TaskControl = { action: "pause", label: "Pause task", icon: icons.pause };
  const resume: TaskControl = { action: "resume", label: "Resume task", icon: icons.play };
  const stop: TaskControl = { action: "stop", label: "Stop task", icon: icons.x };
  const retry: TaskControl = {
    action: "retry",
    label: actions.some((action) => action.outcome === "unknown") ? "Retry after review" : "Retry task",
    icon: icons.refresh,
  };
  if (userHasControl(delegation)) {
    return [HAND_BACK, stop];
  }
  const take = canTakeControl(delegation) ? [TAKE_CONTROL] : [];
  switch (delegation.status) {
    case "starting":
    case "running":
    case "waiting":
      return [pause, ...take, stop];
    case "paused":
      return [resume, ...take, stop];
    case "interrupted":
      // A background agent's session ended with JT: it can only run again.
      return runsInsideJt(delegation) ? [retry, stop] : [resume, retry, stop];
    case "failed":
      return [retry];
    case "idle":
      return goalEndedBlocked(delegation) ? [resume] : [];
    case "stopped":
      return [];
  }
}

/// What the view's controls do: `busy` while one is being given or a request answered, `error`
/// when it was refused. `respond` answers a waiting request with one of its options, when the view
/// can.
export type TaskControls = {
  busy: boolean;
  error: string | null;
  give: (action: DelegationControlAction, expectedStatus: Delegation["status"]) => void;
  respond?: (requestId: string, optionId: string, draftHash?: string) => void;
};

function renderControls(delegation: Delegation, detail: TaskDetail, controls: TaskControls) {
  const offered = taskControls(delegation, detail.actions());
  if (offered.length === 0 && !controls.error) return nothing;
  return html`<div class="task-view__controls">
    ${offered.map((control) => html`<button type="button" class="btn ${control.action === "stop" ? "danger" : ""} task-view__control"
      ?disabled=${controls.busy} @click=${() => controls.give(control.action, delegation.status)}>
      ${control.icon}${control.label}
    </button>`)}
    ${controls.error ? html`<div class="task-view__error" role="status">${controls.error}</div>` : nothing}
  </div>`;
}

/// What a finished task came to: its final words, or what failed.
function result(delegation: Delegation): string | null {
  if (delegation.status === "failed") return delegation.lastError ?? delegation.lastMessage;
  return delegation.lastMessage;
}

/// The goal the work runs toward: its state, and why JT paused or blocked it; its objective when it
/// is no longer the work as handed over; the time it has used, its turns of the most JT gives it,
/// the tokens it has used when its executor reports them, and its budget when it has one.
function renderGoal(delegation: Delegation) {
  const goal = delegation.goal;
  if (!goal) return nothing;
  const line = (label: string, value: string) =>
    html`<div class="task-view__goal-line">${label}: ${value}</div>`;
  return html`<section class="task-view__section task-view__goal">
    <h3 class="task-view__heading">Goal</h3>
    ${line("Status", GOAL_STATES[goal.status])}
    ${goal.reason ? line("Reason", goal.reason) : nothing}
    ${goal.objective !== delegation.instruction ? line("Objective", goal.objective) : nothing}
    ${line("Time used", formatGoalTime(goal.timeUsedSeconds))}
    ${goal.turnsUsed != null && goal.maxTurns != null ? line("Turns used", `${goal.turnsUsed} of ${goal.maxTurns}`) : nothing}
    ${goal.tokensUsed != null ? line("Tokens used", formatTokens(goal.tokensUsed)) : nothing}
    ${goal.tokenBudget != null ? line("Token budget", formatTokens(goal.tokenBudget)) : nothing}
  </section>`;
}

function renderPlan(detail: TaskDetail) {
  if (detail.plan.length === 0) return nothing;
  return html`<section class="task-view__section">
    <h3 class="task-view__heading">Plan</h3>
    <ol class="task-view__plan">
      ${detail.plan.map((step, index) => html`<li class="task-view__step task-view__step--${step.state}">
        <span class="task-view__step-mark" aria-hidden="true">${step.state === "done" ? icons.check : `${index + 1}.`}</span>
        <span class="task-view__step-text">${step.text}</span>
        <span class="task-view__step-state">${STEP_STATES[step.state]}</span>
      </li>`)}
    </ol>
  </section>`;
}

/// The latest words and steps done, and each request the work waits on, with a button for each of
/// its options when the view can answer. A draft under review goes under its question, whole, with
/// its own Approve and Reject.
function renderProgress(delegation: Delegation, detail: TaskDetail, controls?: TaskControls) {
  const steps = detail.plan.length > 0 ? `${detail.stepsDone()} of ${detail.plan.length} steps done` : null;
  const waiting = delegation.status === "waiting" ? delegation.waitingFor : [];
  const said = isFinished(delegation) ? null : delegation.lastMessage;
  if (!steps && waiting.length === 0 && !said) return nothing;
  const respond = controls?.respond;
  return html`<section class="task-view__section">
    <h3 class="task-view__heading">Progress</h3>
    ${steps ? html`<div class="task-view__steps-done">${steps}</div>` : nothing}
    ${repeat(waiting, (request) => request.id, (request) => html`<div class="task-view__request">
      <div class="task-view__waiting">Waiting for you: ${request.title}</div>
      ${draftOf(delegation, request)
        ? html`<jt-draft-review .delegation=${delegation} .busy=${controls?.busy ?? false}
            .answer=${respond ? (optionId: string, hash: string) => respond(request.id, optionId, hash) : null}></jt-draft-review>`
        : respond && controls
          ? renderRequestOptions(request, controls.busy, (option) => respond(request.id, option.id))
          : nothing}
    </div>`)}
    ${said ? html`<div class="task-view__said">${said}</div>` : nothing}
  </section>`;
}

function renderResult(delegation: Delegation) {
  if (!isFinished(delegation)) return nothing;
  const text = result(delegation);
  if (!text) return nothing;
  return html`<section class="task-view__section">
    <h3 class="task-view__heading">Result</h3>
    <div class="task-view__result">${text}</div>
  </section>`;
}

function renderActions(detail: TaskDetail) {
  const actions = detail.actions();
  if (actions.length === 0) return nothing;
  return html`<section class="task-view__section">
    <h3 class="task-view__heading">Actions</h3>
    <ul class="task-view__actions">
      ${repeat(actions, (action) => action.id, (action) => {
        const outcome = OUTCOMES[action.outcome];
        const title = action.title ?? action.kind ?? action.id;
        return html`<li class="task-view__action task-view__action--${action.outcome}">
          <span class="task-view__action-icon" aria-hidden="true">${outcome.icon}</span>
          <span class="task-view__action-title" title=${title}>${title}</span>
          <span class="task-view__action-outcome">${outcome.label}</span>
        </li>`;
      })}
    </ul>
  </section>`;
}

/// The task's view: the work, its executor and state; its goal, for work run as one; the plan with
/// each step's state; the latest words, steps done and what the work waits on; the result once it
/// has ended; each action with how it came out; and the controls its state allows and the answers
/// its requests offer, when the view can give them.
export function renderTaskView(detail: TaskDetail, controls?: TaskControls) {
  const delegation = detail.delegation;
  return html`<section class="task-view">
    <header class="task-view__header">
      <div class="task-view__title" title=${delegation?.instruction ?? ""}>${delegation?.instruction ?? ""}</div>
      ${delegation
        ? html`<div class="task-view__meta">${executorName(delegation.executor)} · ${delegationStateLabel(delegation)}</div>`
        : nothing}
      ${delegation && controls ? renderControls(delegation, detail, controls) : nothing}
    </header>
    <div class="task-view__body">
      ${detail.error ? html`<div class="task-view__error" role="status">${detail.error}</div>` : nothing}
      ${delegation ? renderGoal(delegation) : nothing}
      ${renderPlan(detail)}
      ${delegation ? renderProgress(delegation, detail, controls) : nothing}
      ${delegation ? renderResult(delegation) : nothing}
      ${renderActions(detail)}
    </div>
  </section>`;
}

/// Shows a task over the darkened display, kept current while it is open, with the controls its
/// state allows when `control` can give them, and its requests' options when `respond` can also
/// answer them; resolves when it closes.
export function showTaskView(options: {
  id: string;
  known?: Delegation;
  read: (params: DelegationReadParams) => Promise<DelegationReadResponse>;
  listen: (receive: (notification: ServerNotification) => void) => () => void;
  control?: (params: DelegationControlParams) => Promise<DelegationControlResponse>;
  respond?: (params: DelegationRespondParams) => Promise<DelegationRespondResponse>;
}): Promise<void> {
  return withPromiseModalHost<void>({ value: undefined }, (modal) => {
    const detail = new TaskDetail(options.id, options.known, options.read, () => paint());
    const { control, respond } = options;
    /// One control or answer at a time; the task as it stands afterwards, or why it was refused.
    const send = (request: () => Promise<{ delegation: Delegation }>) => {
      if (!controls || controls.busy) return;
      controls.busy = true;
      controls.error = null;
      paint();
      void request()
        .then(({ delegation }) => {
          detail.delegation = delegation;
        })
        .catch((error: unknown) => {
          controls.error = error instanceof Error ? error.message : String(error);
        })
        .finally(() => {
          controls.busy = false;
          paint();
          void detail.refresh();
        });
    };
    const controls: TaskControls | undefined = control && {
      busy: false,
      error: null,
      // The control holds only while the task is as the user saw it.
      give: (action, expectedStatus) => send(() => control({ id: options.id, action, expectedStatus })),
      respond: respond && ((requestId, optionId, draftHash) =>
        send(() => respond({ id: options.id, requestId, optionId, ...(draftHash ? { draftHash } : {}) }))),
    };
    const paint = () =>
      modal.render(() =>
        renderModalDialog({
          label: detail.delegation?.instruction || "Task",
          description: "Task",
          className: "jt-modal--task",
          onCancel: () => {
            unlisten();
            modal.finish();
          },
          content: renderTaskView(detail, controls),
        }),
      );
    const unlisten = options.listen((notification) => detail.apply(notification));
    paint();
    void detail.refresh();
  });
}
