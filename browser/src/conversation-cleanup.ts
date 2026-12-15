// Closes the tabs a conversation opened when JT's backend archives or deletes it.
import type { Express } from "express";
import { createSubsystemLogger } from "#host/logging-core";
import { getBrowserControlState } from "./browser-control-state.js";
import { closeTrackedBrowserTabsForSessions } from "./browser/session-tab-registry.js";

const log = createSubsystemLogger("browser").child("conversations");

function normalizeConversations(value: unknown): string[] {
  if (!Array.isArray(value)) {
    return [];
  }
  const keys = new Set<string>();
  for (const entry of value) {
    const normalized = typeof entry === "string" ? entry.trim() : "";
    if (normalized) {
      keys.add(normalized);
    }
  }
  return [...keys];
}

/** Best-effort cleanup of the tabs the given conversations own. */
export async function closeConversationTabs(conversations: string[]): Promise<number> {
  if (conversations.length === 0) {
    return 0;
  }
  try {
    return await closeTrackedBrowserTabsForSessions({
      sessionKeys: conversations,
      onWarn: (message) => log.warn(message),
      getResolvedBrowserConfig: async () => getBrowserControlState()?.resolved ?? null,
    });
  } catch (error) {
    log.warn(`failed to close conversation tabs: ${String(error)}`);
    return 0;
  }
}

/** `POST /conversations/close` with `{ conversations: [id, ...] }`. */
export function registerConversationCleanupRoute(app: Express) {
  app.post("/conversations/close", async (req, res) => {
    const conversations = normalizeConversations(
      (req.body as { conversations?: unknown } | undefined)?.conversations,
    );
    res.json({ closed: await closeConversationTabs(conversations) });
  });
}
