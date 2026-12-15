import { expect, it, vi } from "vitest";
import type { ServerRequest } from "../protocol/ServerRequest";
import { Approvals, isApprovalRequest, type ApprovalRequest } from "./approvals";

const question = (id: number, threadId: string): ApprovalRequest => ({
  method: "item/tool/requestUserInput",
  id,
  params: { threadId, turnId: "turn", itemId: `item-${id}`, questions: [], isBlocking: true, autoResolutionMs: null },
});

it("keeps each conversation's requests, oldest first, until one is removed", () => {
  const changed = vi.fn();
  const approvals = new Approvals(changed);
  approvals.add(question(1, "a"));
  approvals.add(question(2, "b"));
  approvals.add(question(3, "a"));
  // The same request again is not a second one.
  approvals.add(question(1, "a"));
  expect(changed).toHaveBeenCalledTimes(3);
  expect(approvals.forThread("a").map((request) => request.id)).toEqual([1, 3]);
  expect(approvals.forThread("b").map((request) => request.id)).toEqual([2]);

  approvals.remove(1);
  approvals.remove(99);
  expect(changed).toHaveBeenCalledTimes(4);
  expect(approvals.forThread("a").map((request) => request.id)).toEqual([3]);
  expect(approvals.count).toBe(2);
});

it("answers approvals and questions, not tool calls", () => {
  expect(isApprovalRequest(question(1, "a"))).toBe(true);
  const call = { method: "item/tool/call", id: 2, params: {} } as unknown as ServerRequest;
  expect(isApprovalRequest(call)).toBe(false);
});

it("leaves every MCP form to the backend, a tool approval's included", () => {
  // MCP tool calls are asked by the backend's gate as questions; an MCP server's own forms are
  // outside JT's contract, whatever they claim to be.
  const form = (meta: unknown) => ({
    method: "mcpServer/elicitation/request", id: 5,
    params: { threadId: "a", turnId: null, serverName: "docs", mode: "form", _meta: meta, message: "Allow?", requestedSchema: { type: "object", properties: {} } },
  }) as unknown as ServerRequest;
  expect(isApprovalRequest(form({ codex_approval_kind: "mcp_tool_call" }))).toBe(false);
  expect(isApprovalRequest(form(null))).toBe(false);
});
