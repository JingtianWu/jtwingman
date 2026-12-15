import { expect, it } from "vitest";
import "../components/jt-left-panel";
import type { JtLeftPanel } from "../components/jt-left-panel";
import { connectJtState } from "./jt-state";

it("the Daily Context card says what the shell reports", async () => {
  const left = document.createElement("jt-left-panel") as JtLeftPanel;
  left.list = { pinned: [], recents: [], hasMoreRecents: false, loadingRecents: false, search: null, showArchived: false,
    sort: { pinned: "recency", recents: "recency" }, activeId: null, error: null };
  connectJtState(left);
  document.body.append(left);
  const shown = async () => {
    await left.updateComplete;
    await (left.querySelector("jt-context-card") as HTMLElement & { updateComplete: Promise<boolean> }).updateComplete;
    return left.querySelector(".context-line--activity")?.textContent?.trim();
  };
  expect(await shown()).toBe("Connecting");
  // The talk keys go down, JT answers, and the last sound ends.
  const said = [];
  for (const state of ["idle", "listening", "thinking", "speaking", "idle", "failed"] as const) {
    window.hudState.receive(state);
    said.push(await shown());
  }
  expect(said).toEqual(["Ready", "Listening", "Thinking", "Speaking", "Ready", "Voice is off"]);
});
