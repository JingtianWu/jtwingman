import { describe, expect, it } from "vitest";
import { Conversation } from "./conversation";
import type { ThreadVoiceItem } from "../protocol/v2/ThreadVoiceItem";

function segment(id: string, role: "user" | "assistant", text: string, createdAtMs: number): Extract<ThreadVoiceItem, { type: "transcriptSegment" }> {
  return { id, voiceSessionId: "s", createdAtMs: BigInt(createdAtMs), type: "transcriptSegment", role, text };
}

describe("Conversation", () => {
  it("refreshes cached history while preserving newer live updates and the loaded range", () => {
    const conversation = new Conversation(() => {});
    const reply = segment("reply", "assistant", "Hello", 2000);
    conversation.prependHistory([
      { type: "realtime", position: 0, item: segment("older", "user", "old", 1000) },
      { type: "realtime", position: 1, item: reply },
    ], "older-cursor");
    const before = conversation.snapshot();
    conversation.apply({ method: "thread/voice/item/transcript/delta", params: { threadId: "A", itemId: "reply", delta: " there" } });
    conversation.refreshHistory([{ type: "realtime", position: 1, item: reply }], before);
    expect(conversation.rows().map((row) => row.kind === "said" ? row.text : "")).toEqual(["old", "Hello there"]);
    expect(conversation.nextCursor).toBe("older-cursor");
    expect(before.records[1]).toMatchObject({ text: "Hello" });
  });

  it("keeps records in the order they were made, not the order they arrive", () => {
    const conversation = new Conversation(() => {});
    conversation.apply({
      method: "thread/voice/item/started",
      params: { threadId: "t", item: segment("reply", "assistant", "Vacuum? I love it.", 2000) },
    });
    conversation.apply({
      method: "thread/voice/item/completed",
      params: { threadId: "t", item: segment("line", "user", "Vacuum", 1000) },
    });
    expect(conversation.rows().map((row) => row.id)).toEqual(["line", "reply"]);
  });

  it("merges overlapping older pages without duplicating or reverting a live message", () => {
    const conversation = new Conversation(() => {});
    const reply = segment("reply", "assistant", "current", 2000);
    conversation.apply({ method: "thread/voice/item/started", params: { threadId: "t", item: reply } });
    conversation.prependHistory([
      { type: "realtime", position: 0, item: segment("user", "user", "hello", 1000) },
      { type: "realtime", position: 1, item: { ...reply, text: "stale" } },
    ], "cursor");
    conversation.prependHistory([
      { type: "realtime", position: 0, item: segment("older", "user", "earlier", 500) },
      { type: "realtime", position: 1, item: segment("user", "user", "hello", 1000) },
    ], null);
    expect(conversation.rows()).toEqual([
      { kind: "said", id: "older", role: "user", text: "earlier", time: 500, live: false },
      { kind: "said", id: "user", role: "user", text: "hello", time: 1000, live: false },
      { kind: "said", id: "reply", role: "assistant", text: "current", time: 2000, live: true },
    ]);
  });

  it("keeps live promoted items when a stale history page contains the same item", () => {
    const conversation = new Conversation(() => {});
    const current = { type: "userMessage" as const, id: "item", clientId: null, content: [{ type: "text" as const, text: "current", text_elements: [] }] };
    conversation.apply({ method: "item/completed", params: { threadId: "t", turnId: "turn", item: current, completedAtMs: 1000 } });
    conversation.prependHistory([
      { type: "item", position: 0, turnId: "turn", item: { ...current, content: [] } },
      { type: "realtime", position: 1, item: {
        id: "promotion", voiceSessionId: "s", createdAtMs: 1000n,
        type: "bemItemPromoted", turnId: "turn", itemId: "item", presentation: { type: "wholeItem" },
      } },
    ], null);
    expect(conversation.rows()).toEqual([{ kind: "item", id: "promotion", item: current, time: 1000 }]);
    conversation.reset();
    expect(conversation.rows()).toEqual([]);
    expect(conversation.nextCursor).toBeNull();
  });
});
