import { describe, expect, it, vi } from "vitest";
import { Conversation } from "./conversation";
import { ConversationHistory } from "./conversation-history";
import type { ThreadTimelineListResponse } from "../protocol/v2/ThreadTimelineListResponse";

function page(id: string, nextCursor: string | null = null): ThreadTimelineListResponse {
  return {
    activeVoiceSessionAtPageStart: null,
    data: [{
      type: "realtime", position: 0,
      item: { id, voiceSessionId: "s", createdAtMs: 1000n, type: "transcriptSegment", role: "user", text: id },
    }],
    nextCursor,
  };
}

function setup() {
  const requests: {
    params: { threadId: string; cursor?: string; limit: number };
    resolve: (page: ThreadTimelineListResponse) => void;
    reject: (error: Error) => void;
  }[] = [];
  const conversation = new Conversation(() => {});
  const ui = {
    setLoadingOlder: vi.fn(),
    setError: vi.fn(),
    prepend: vi.fn((update: () => void) => update()),
    capturePosition: vi.fn(() => ({ scrollTop: 180, anchorToEnd: false })),
    showPosition: vi.fn(),
  };
  const history = new ConversationHistory(conversation, (params) => new Promise((resolve, reject) => {
    requests.push({ params, resolve, reject });
  }), ui);
  return { conversation, history, requests, ui };
}

describe("ConversationHistory", () => {
  it("restores a conversation's loaded history, cursor, and reading position on return", async () => {
    const { conversation, history, requests, ui } = setup();
    const a = history.show("A");
    requests[0].resolve(page("A-tail", "A-cursor"));
    await a;
    const older = history.loadOlder();
    requests[1].resolve(page("A-older", "A-next"));
    await older;
    const b = history.show("B");
    requests[2].resolve(page("B-tail"));
    await b;

    const returning = history.show("A");
    expect(conversation.rows().map((row) => row.id)).toEqual(["A-older", "A-tail"]);
    expect(conversation.nextCursor).toBe("A-next");
    expect(ui.showPosition).toHaveBeenLastCalledWith({ scrollTop: 180, anchorToEnd: false });
    const fresh = page("A-tail", "A-cursor");
    const entry = fresh.data[0];
    if (entry.type === "realtime" && entry.item.type === "transcriptSegment") {
      entry.item.text = "refreshed";
    }
    requests[3].resolve(fresh);
    await returning;
    expect(conversation.rows().map((row) => row.id)).toEqual(["A-older", "A-tail"]);
    expect(conversation.rows()[1]).toMatchObject({ text: "refreshed" });
    expect(conversation.nextCursor).toBe("A-next");
  });

  it("rejects an older page after switching, without changing the new view's cursor or loading state", async () => {
    const { conversation, history, requests, ui } = setup();
    const a = history.show("A");
    requests[0].resolve(page("A-tail", "A-cursor"));
    await a;
    const olderA = history.loadOlder();

    const b = history.show("B");
    expect(conversation.rows()).toEqual([]);
    expect(conversation.nextCursor).toBeNull();
    requests[2].resolve(page("B-tail", "B-cursor"));
    await b;
    const olderB = history.loadOlder();
    requests[1].resolve(page("A-old", "A-next"));
    await olderA;

    expect(conversation.rows().map((row) => row.id)).toEqual(["B-tail"]);
    expect(conversation.nextCursor).toBe("B-cursor");
    expect(ui.setLoadingOlder).toHaveBeenLastCalledWith(true);
    expect(ui.prepend).not.toHaveBeenCalled();
    expect(requests[3].params).toEqual({ threadId: "B", cursor: "B-cursor", limit: 100 });
    requests[3].resolve(page("B-old"));
    await olderB;
    expect(conversation.rows().map((row) => row.id)).toEqual(["B-old", "B-tail"]);
    expect(ui.setLoadingOlder).toHaveBeenLastCalledWith(false);
  });

  it("rejects a previous visit's initial response even after returning to the same thread", async () => {
    const { conversation, history, requests } = setup();
    const firstA = history.show("A");
    const b = history.show("B");
    const secondA = history.show("A");
    requests[2].resolve(page("A-current", "current-cursor"));
    await secondA;
    requests[0].resolve(page("A-stale", "stale-cursor"));
    requests[1].resolve(page("B-stale"));
    await Promise.all([firstA, b]);
    expect(conversation.rows().map((row) => row.id)).toEqual(["A-current"]);
    expect(conversation.nextCursor).toBe("current-cursor");
  });

  it("does not publish errors from retired initial or older requests", async () => {
    const { history, requests, ui } = setup();
    const a = history.show("A");
    requests[0].resolve(page("A-tail", "cursor"));
    await a;
    const olderA = history.loadOlder();
    const b = history.show("B");
    const c = history.show("C");
    requests[1].reject(new Error("old page failed"));
    requests[2].reject(new Error("old view failed"));
    requests[3].resolve(page("C-tail"));
    await Promise.all([olderA, b, c]);
    expect(ui.setError).not.toHaveBeenCalled();
  });

  it("keeps live text and completion state when the initial history snapshot arrives", async () => {
    const { conversation, history, requests } = setup();
    const showing = history.show("A");
    const reply = { id: "reply", voiceSessionId: "s", createdAtMs: 2000n, type: "transcriptSegment" as const, role: "assistant" as const, text: "Hello" };
    conversation.apply({ method: "thread/voice/item/started", params: { threadId: "A", item: reply } });
    conversation.apply({ method: "thread/voice/item/transcript/delta", params: { threadId: "A", itemId: "reply", delta: " there" } });
    const completed = { ...reply, id: "completed", text: "Done", createdAtMs: 3000n };
    conversation.apply({ method: "thread/voice/item/completed", params: { threadId: "A", item: completed } });
    conversation.apply({ method: "thread/voice/item/started", params: { threadId: "A", item: { ...reply, id: "new-live", createdAtMs: 4000n, text: "Not in snapshot" } } });
    const snapshot = page("user", "cursor");
    snapshot.data.push({ type: "realtime", position: 1, item: { ...reply, text: "stale" } });
    snapshot.data.push({ type: "realtime", position: 2, item: { ...completed, text: "also stale" } });
    requests[0].resolve(snapshot);
    await showing;
    expect(conversation.rows()).toEqual([
      { kind: "said", id: "user", role: "user", text: "user", time: 1000, live: false },
      { kind: "said", id: "reply", role: "assistant", text: "Hello there", time: 2000, live: true },
      { kind: "said", id: "completed", role: "assistant", text: "Done", time: 3000, live: false },
      { kind: "said", id: "new-live", role: "assistant", text: "Not in snapshot", time: 4000, live: true },
    ]);
    conversation.apply({ method: "thread/voice/item/transcript/delta", params: { threadId: "A", itemId: "reply", delta: "!" } });
    expect(conversation.rows()[1]).toMatchObject({ text: "Hello there!", live: true });
  });

  it("allows only one older request per visit and allows retry after failure", async () => {
    const { conversation, history, requests, ui } = setup();
    const showing = history.show("A");
    await history.loadOlder();
    expect(requests).toHaveLength(1);
    requests[0].resolve(page("tail", "cursor"));
    await showing;
    const older = history.loadOlder();
    await history.loadOlder();
    expect(requests).toHaveLength(2);
    requests[1].reject(new Error("offline"));
    await older;
    expect(ui.setError).toHaveBeenCalledWith("could not load earlier messages: offline");
    expect(ui.setLoadingOlder).toHaveBeenLastCalledWith(false);
    expect(conversation.nextCursor).toBe("cursor");
    const retry = history.loadOlder();
    requests[2].resolve(page("older"));
    await retry;
    expect(conversation.rows().map((row) => row.id)).toEqual(["older", "tail"]);
    await history.loadOlder();
    expect(requests).toHaveLength(3);
  });
});
