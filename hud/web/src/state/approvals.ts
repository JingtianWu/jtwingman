import type { RequestId } from "../protocol/RequestId";
import type { ServerRequest } from "../protocol/ServerRequest";

/// The requests JT's approval panel answers; MCP tool calls are asked by the backend's gate
/// as questions (`item/tool/requestUserInput`).
export type ApprovalRequest = Extract<ServerRequest, {
  method:
    | "item/commandExecution/requestApproval"
    | "item/fileChange/requestApproval"
    | "item/permissions/requestApproval"
    | "item/tool/requestUserInput";
}>;

const ANSWERED_METHODS: ReadonlySet<string> = new Set([
  "item/commandExecution/requestApproval",
  "item/fileChange/requestApproval",
  "item/permissions/requestApproval",
  "item/tool/requestUserInput",
]);

export function isApprovalRequest(request: ServerRequest): request is ApprovalRequest {
  return ANSWERED_METHODS.has(request.method);
}

/// Requests waiting for the user, oldest first, until answered here or resolved by the backend.
export class Approvals {
  private queue: ApprovalRequest[] = [];
  /// Requests answered here whose end the backend has not confirmed.
  private sent = new Map<RequestId, ApprovalRequest>();

  constructor(private readonly changed: () => void) {}

  add(request: ApprovalRequest): void {
    if (this.queue.some((entry) => entry.id === request.id)) return;
    this.queue.push(request);
    this.changed();
  }

  /// Answered here: it is off the list unless the answer is refused.
  answered(id: RequestId): void {
    const request = this.queue.find((entry) => entry.id === id);
    this.remove(id);
    if (request) this.sent.set(id, request);
  }

  /// The answer to request `id` did not go out: it still waits.
  askAgain(id: RequestId): void {
    const request = this.sent.get(id);
    this.sent.delete(id);
    if (request) this.add(request);
  }

  /// Ended by the backend: answered, cancelled, or its turn ended.
  remove(id: RequestId): void {
    this.sent.delete(id);
    const before = this.queue.length;
    this.queue = this.queue.filter((entry) => entry.id !== id);
    if (this.queue.length !== before) this.changed();
  }

  forThread(threadId: string | null): readonly ApprovalRequest[] {
    return this.queue.filter((entry) => entry.params.threadId === threadId);
  }

  get count(): number {
    return this.queue.length;
  }
}
