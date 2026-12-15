import { dealtWith } from "./notices";
import type { ServerNotification } from "../protocol/ServerNotification";
import type { Delegation } from "../protocol/v2/Delegation";
import type { DelegationListParams } from "../protocol/v2/DelegationListParams";
import type { DelegationListResponse } from "../protocol/v2/DelegationListResponse";
import type { DelegationAction } from "../protocol/v2/DelegationAction";
import type { DelegationPlanStep } from "../protocol/v2/DelegationPlanStep";
import type { DelegationReadParams } from "../protocol/v2/DelegationReadParams";
import type { DelegationReadResponse } from "../protocol/v2/DelegationReadResponse";
import type { Notice } from "../protocol/v2/Notice";

/// What a conversation's work is doing, for the dot on its row.
export type WorkState = "running" | "waiting";

/// What JT is doing now.
const WORKING: ReadonlySet<Delegation["status"]> = new Set(["starting", "running", "waiting"]);
/// Work in progress: what JT is doing, and what waits for the user to resume it.
const OPEN: ReadonlySet<Delegation["status"]> = new Set([...WORKING, "paused", "interrupted"]);
/// Open work that goes no further without the user: it leads Ongoing tasks.
const NEEDS_USER: ReadonlySet<Delegation["status"]> = new Set(["waiting", "interrupted"]);
/// How many ended tasks Ongoing tasks keeps while their news is new.
const SETTLED_SHOWN = 3;

/// The work JT handed to executors, kept current by the backend's `delegation/updated`: the work
/// in progress for Ongoing tasks and the conversations' rows, and every delegation by id.
export class Delegations {
  private open = new Map<string, Delegation>();
  private known = new Map<string, Delegation>();
  /// Ids changed while the list loads; their notice is newer than the page.
  private changedWhileLoading: Set<string> | null = null;

  constructor(
    private readonly list: (params: DelegationListParams) => Promise<DelegationListResponse>,
    private readonly changed: () => void,
  ) {}

  async load(): Promise<void> {
    const changedWhileLoading = new Set<string>();
    this.changedWhileLoading = changedWhileLoading;
    try {
      const found = new Map<string, Delegation>();
      let cursor: string | null = null;
      do {
        const page: DelegationListResponse = await this.list({ cursor, open: true });
        for (const delegation of page.data) found.set(delegation.id, delegation);
        cursor = page.nextCursor;
      } while (cursor);
      for (const [id, delegation] of this.open) {
        if (changedWhileLoading.has(id)) found.set(id, delegation);
      }
      for (const id of changedWhileLoading) {
        if (!this.open.has(id)) found.delete(id);
      }
      this.open = found;
      this.changed();
    } finally {
      if (this.changedWhileLoading === changedWhileLoading) this.changedWhileLoading = null;
    }
  }

  /// Every delegation, so a task card in history opens its task's view. A change that arrived
  /// while the list loaded is newer than the page and stays.
  async loadKnown(): Promise<void> {
    const changed = new Map(this.known);
    const found = new Map<string, Delegation>();
    let cursor: string | null = null;
    do {
      const page: DelegationListResponse = await this.list({ cursor });
      for (const delegation of page.data) found.set(delegation.id, delegation);
      cursor = page.nextCursor;
    } while (cursor);
    for (const [id, delegation] of this.known) {
      if (changed.get(id) !== delegation) found.set(id, delegation);
    }
    this.known = found;
    this.changed();
  }

  apply(notification: ServerNotification): void {
    if (notification.method !== "delegation/updated") return;
    const { delegation } = notification.params;
    this.changedWhileLoading?.add(delegation.id);
    this.known.set(delegation.id, delegation);
    if (OPEN.has(delegation.status)) {
      this.open.set(delegation.id, delegation);
    } else {
      this.open.delete(delegation.id);
    }
    this.changed();
  }

  byId(): ReadonlyMap<string, Delegation> {
    return new Map(this.known);
  }

  /// The open work Ongoing tasks lists: what needs the user, then the rest, each newest first.
  ongoing(): Delegation[] {
    return [...this.open.values()].sort((a, b) =>
      Number(NEEDS_USER.has(b.status)) - Number(NEEDS_USER.has(a.status)) ||
      b.createdAt - a.createdAt || (a.id < b.id ? 1 : -1));
  }

  /// Work that just came to an end, the latest first: finished or failed work stays under the open
  /// work until the user has heard or read its news, and only the latest few do.
  settled(notices: readonly Notice[]): Delegation[] {
    const news = new Set(notices.flatMap((notice) =>
      (notice.kind === "finished" || notice.kind === "failed") && notice.delegationId && !dealtWith(notice)
        ? [notice.delegationId] : []));
    return [...this.known.values()]
      .filter((delegation) => (delegation.status === "idle" || delegation.status === "failed") && news.has(delegation.id))
      .sort((a, b) => b.updatedAt - a.updatedAt)
      .slice(0, SETTLED_SHOWN);
  }

  /// Each conversation with work JT is doing: waiting when any of it waits for the user.
  byThread(): ReadonlyMap<string, WorkState> {
    const states = new Map<string, WorkState>();
    for (const delegation of this.open.values()) {
      if (!delegation.threadId || !WORKING.has(delegation.status)) continue;
      if (delegation.status === "waiting") {
        states.set(delegation.threadId, "waiting");
      } else if (!states.has(delegation.threadId)) {
        states.set(delegation.threadId, "running");
      }
    }
    return states;
  }
}

/// Work that has ended: it shows its result.
const FINISHED: ReadonlySet<Delegation["status"]> = new Set(["idle", "stopped", "failed"]);

export function isFinished(delegation: Delegation): boolean {
  return FINISHED.has(delegation.status);
}

/// One page of actions and the cursor it was read from.
type ActionPage = { cursor: string | null; actions: DelegationAction[] };

/// One task as its view shows it: the delegation, its plan and its actions, read with
/// `delegation/read` and read again on each `delegation/updated` for it. A read goes on from the
/// first page that still has an action under way, since such an action can change.
export class TaskDetail {
  delegation: Delegation | null;
  plan: DelegationPlanStep[] = [];
  /// The last read's failure, until a read succeeds.
  error: string | null = null;
  private pages: ActionPage[] = [];
  private reading: Promise<void> | null = null;
  private readAgain = false;

  constructor(
    readonly id: string,
    known: Delegation | undefined,
    private readonly read: (params: DelegationReadParams) => Promise<DelegationReadResponse>,
    private readonly changed: () => void,
  ) {
    this.delegation = known ?? null;
  }

  /// Reads the task, and again whenever it is asked while a read is under way.
  refresh(): Promise<void> {
    if (this.reading) {
      this.readAgain = true;
      return this.reading;
    }
    this.reading = (async () => {
      try {
        do {
          this.readAgain = false;
          await this.readPages();
        } while (this.readAgain);
      } finally {
        this.reading = null;
      }
    })();
    return this.reading;
  }

  apply(notification: ServerNotification): void {
    if (notification.method !== "delegation/updated" || notification.params.delegation.id !== this.id) return;
    this.delegation = notification.params.delegation;
    this.changed();
    void this.refresh();
  }

  /// The actions so far, oldest first.
  actions(): DelegationAction[] {
    return this.pages.flatMap((page) => page.actions);
  }

  /// Steps done out of the plan.
  stepsDone(): number {
    return this.plan.filter((step) => step.state === "done").length;
  }

  private async readPages(): Promise<void> {
    const running = this.pages.findIndex((page) => page.actions.some((action) => action.outcome === "running"));
    const start = running >= 0 ? running : Math.max(0, this.pages.length - 1);
    const kept = this.pages.slice(0, start);
    let cursor = this.pages[start]?.cursor ?? null;
    try {
      for (;;) {
        const response = await this.read({ id: this.id, cursor });
        this.delegation = response.delegation;
        this.plan = response.plan;
        kept.push({ cursor, actions: response.actions });
        if (!response.nextCursor) break;
        cursor = response.nextCursor;
      }
      this.pages = kept;
      this.error = null;
    } catch (error) {
      this.error = error instanceof Error ? error.message : String(error);
    }
    this.changed();
  }
}
