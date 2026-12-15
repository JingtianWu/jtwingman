import { modeSettings } from "./permission-modes";
import { beforeEach, expect, it, vi } from "vitest";
import type { Client } from "../client";
import type { LocalThreadResumeResponse } from "../protocol/v2/LocalThreadResumeResponse";
import { saveStoredActiveConversation } from "./page-state";
import { SessionSwitch, workingDirectoryFromUri, type ShellVoiceCommand } from "./session-switch";

beforeEach(() => localStorage.clear());

const HOME = "/Users/someone";
// New conversations start in the configured mode, Full Access unless a test says otherwise.
const STARTED = { cwd: HOME, approvalPolicy: "never", approvalsReviewer: "user", permissions: ":danger-full-access" };
// A reopened conversation keeps its own mode.
const RESUMED = { cwd: HOME };
type Effective = Pick<LocalThreadResumeResponse, "cwd" | "approvalPolicy" | "approvalsReviewer" | "sandbox">;
const MATCHING: Effective = {
  cwd: HOME, approvalPolicy: "on-request", approvalsReviewer: "user", sandbox: { type: "readOnly", networkAccess: false },
};

// Start and resume replies report the requested settings unless `reply` says otherwise.
function setup(reply: (method: string, params: { threadId?: string }) => Promise<unknown> = async () => undefined) {
  const empty = new Set<string>();
  const selected = vi.fn((id: string, fresh: boolean) => { if (fresh) empty.add(id); });
  const connection = vi.fn();
  const ended = vi.fn();
  const shell: ShellVoiceCommand[] = [];
  const request = vi.fn(async (method: string, params: { threadId?: string }) => {
    const answer = await reply(method, params);
    if (method === "thread/list") return answer ?? { data: [{ id: "recent" }] };
    if (method === "thread/start") return { thread: { id: "new" }, ...MATCHING, ...(answer as object) };
    if (method === "thread/resume") return { ...MATCHING, ...(answer as object) };
    return answer;
  });
  const modeChanged = vi.fn();
  const session = new SessionSwitch(
    { request } as unknown as Client, selected, connection, (command) => shell.push(command), ended,
    (id) => empty.has(id), async () => modeSettings("full"), modeChanged);
  session.useWorkingDirectory(HOME);
  const methods = () => request.mock.calls.map(([method, params]) => `${method} ${params.threadId ?? ""}`.trim());
  return { session, request, selected, connection, ended, shell, methods, empty, modeChanged };
}

it("opens the most recent conversation, or a new one, and asks the shell for its voice", async () => {
  const recent = setup();
  await recent.session.openInitial();
  expect(recent.methods()).toEqual(["thread/list", "thread/resume recent"]);
  expect(recent.request.mock.calls[1][1]).toEqual({ threadId: "recent", ...RESUMED });
  expect(recent.selected).toHaveBeenCalledWith("recent", false);
  expect(recent.shell).toEqual([{ type: "voice-on", threadId: "recent" }]);

  const empty = setup(async (method) => (method === "thread/list" ? { data: [] } : undefined));
  await empty.session.openInitial();
  expect(empty.methods()).toEqual(["thread/list", "thread/start"]);
  expect(empty.request.mock.calls[1][1]).toEqual(STARTED);
  expect(empty.selected).toHaveBeenCalledWith("new", true);
  expect(empty.shell).toEqual([{ type: "voice-on", threadId: "new" }]);
});

it("restores the last-open thread even when another thread is more recent", async () => {
  saveStoredActiveConversation("saved");
  const { session, selected, methods } = setup();
  await session.openInitial();
  expect(selected).toHaveBeenCalledWith("saved", false);
  expect(methods()).not.toContain("thread/list");
});

it.each([
  "no rollout found for thread id saved",
  "session saved is archived. Use `thread/unarchive` to unarchive it first.",
])("falls back when the saved conversation is unavailable: %s", async (message) => {
  saveStoredActiveConversation("saved");
  const { session, selected } = setup(async (method, params) => {
    if (method === "thread/resume" && params.threadId === "saved") throw new Error(message);
  });
  await session.openInitial();
  expect(selected.mock.calls).toEqual([["recent", false]]);
});

it("preserves a real startup error instead of silently opening a different thread", async () => {
  saveStoredActiveConversation("saved");
  const { session, selected, shell } = setup(async (method) => {
    if (method === "thread/resume") throw new Error("connection lost");
  });
  await expect(session.openInitial()).rejects.toThrow("connection lost");
  expect(selected).not.toHaveBeenCalled();
  expect(shell).toEqual([]);
});

it("leaves the previous conversation's voice before resuming the next", async () => {
  const { session, shell, methods, ended, connection } = setup();
  await session.openInitial();
  shell.length = 0;
  await session.open("other");
  expect(shell).toEqual([{ type: "voice-leave" }, { type: "voice-on", threadId: "other" }]);
  expect(ended).toHaveBeenCalledWith("recent");
  expect(connection).toHaveBeenCalledWith({ kind: "connecting" });
  expect(methods().at(-1)).toBe("thread/resume other");
});

it("ignores what the shell reports for a conversation already left", async () => {
  const { session, connection } = setup();
  await session.openInitial();
  await session.open("other");
  connection.mockClear();
  session.connectionChanged("recent", { kind: "reconnecting", cause: "disconnected" });
  expect(connection).not.toHaveBeenCalled();
  session.connectionChanged("other", { kind: "connected", threadId: "other" });
  expect(connection).toHaveBeenCalledWith({ kind: "connected", threadId: "other" });
});

it("passes on a voice session the shell lost", async () => {
  const { session, ended } = setup();
  session.voiceEnded("recent");
  expect(ended).toHaveBeenCalledWith("recent");
});

it("joins a repeated open while the resume is pending, and asks for voice once", async () => {
  let release!: () => void;
  const blocked = new Promise<void>((resolve) => { release = resolve; });
  const { session, shell } = setup(async (method, params) => {
    if (method === "thread/resume" && params.threadId === "B") await blocked;
  });
  await session.open("A");
  const first = session.open("B");
  const second = session.open("B");
  expect(shell).toEqual([{ type: "voice-on", threadId: "A" }, { type: "voice-leave" }]);
  release();
  await Promise.all([first, second]);
  expect(shell.at(-1)).toEqual({ type: "voice-on", threadId: "B" });
  expect(shell.filter((command) => command.type === "voice-on")).toHaveLength(2);
});

it("a switch overtaken by another one never asks for voice", async () => {
  let rejectA!: (error: Error) => void;
  const pending = new Promise<never>((_, reject) => { rejectA = reject; });
  const { session, shell } = setup(async (method, params) => {
    if (method === "thread/resume" && params.threadId === "A") return pending;
  });
  const a = expect(session.open("A")).rejects.toThrow("no rollout found for thread id A");
  const b = session.open("B");
  rejectA(new Error("no rollout found for thread id A"));
  await Promise.all([a, b]);
  expect(shell).toEqual([{ type: "voice-on", threadId: "B" }]);
});

it("reopening the voice conversation asks the shell to try again; Retry does too", async () => {
  const { session, shell } = setup();
  await session.openInitial();
  await session.open("recent");
  session.retry();
  expect(shell).toEqual([
    { type: "voice-on", threadId: "recent" },
    { type: "voice-on", threadId: "recent" },
    { type: "voice-retry" },
  ]);
});

it("wakes a resting voice session for a message, and only a resting one of the voice conversation", async () => {
  const { session, shell, connection } = setup();
  await session.openInitial();
  shell.length = 0;
  expect(session.wake("recent")).toBe(false);
  session.connectionChanged("recent", { kind: "connected", threadId: "recent" });
  expect(session.wake("recent")).toBe(false);
  session.connectionChanged("recent", { kind: "dormant" });
  expect(connection).toHaveBeenLastCalledWith({ kind: "dormant" });
  expect(session.wake("other")).toBe(false);
  expect(shell).toEqual([]);
  expect(session.wake("recent")).toBe(true);
  expect(shell).toEqual([{ type: "voice-retry" }]);
  // Once the shell reports it waking, a message no longer wakes it.
  session.connectionChanged("recent", { kind: "connecting" });
  expect(session.wake("recent")).toBe(false);

  // Another conversation's voice starts afresh, not resting.
  session.connectionChanged("recent", { kind: "dormant" });
  await session.open("other");
  shell.length = 0;
  expect(session.wake("other")).toBe(false);
  expect(session.wake("recent")).toBe(false);
  expect(shell).toEqual([]);
});

it("turns voice off when the page goes away, including during a switch", async () => {
  let release!: () => void;
  const blocked = new Promise<void>((resolve) => { release = resolve; });
  const { session, shell, ended } = setup(async (method, params) => {
    if (method === "thread/resume" && params.threadId === "other") await blocked;
  });
  await session.openInitial();
  const switching = session.open("other");
  session.stop();
  release();
  await switching;
  expect(shell).toEqual([{ type: "voice-on", threadId: "recent" }, { type: "voice-leave" }, { type: "voice-off" }]);
  expect(ended.mock.calls).toEqual([["recent"]]);
});

it.each<[string, Partial<Effective>]>([
  ["working folder", { cwd: "/Users/someone/.jtwingman-dev" }],
])("keeps voice off when a resumed conversation reports a different %s, until it is chosen again", async (_, mismatch) => {
  let checked = false;
  const { session, shell, connection, methods } = setup(async (method) => {
    if (method !== "thread/resume" || checked) return undefined;
    checked = true;
    return mismatch;
  });
  await session.open("old");
  expect(shell).toEqual([{ type: "voice-off" }]);
  expect(connection).toHaveBeenLastCalledWith({ kind: "failed", message: expect.stringContaining("Voice is off"), retry: false });
  session.retry();
  expect(shell).toEqual([{ type: "voice-off" }]);

  // Choosing it again resumes and checks again; this reply matches.
  await session.open("old");
  expect(methods().filter((call) => call.startsWith("thread/resume"))).toHaveLength(2);
  expect(shell.at(-1)).toEqual({ type: "voice-on", threadId: "old" });
});

it("keeps voice off for an empty conversation whose start reply differed, even when reopened", async () => {
  const { session, shell, connection } = setup(async (method) => (
    method === "thread/start" ? { cwd: "/elsewhere" } : undefined));
  await session.startNew();
  await session.open("other");
  // An empty conversation has no rollout to resume, so only its start reply counts.
  await session.open("new", { fresh: true });
  expect(shell.filter((command) => command.type === "voice-on")).toEqual([{ type: "voice-on", threadId: "other" }]);
  expect(connection).toHaveBeenLastCalledWith({ kind: "failed", message: expect.stringContaining("Voice is off"), retry: false });
});

it.each([
  ["file:///Users/someone", "/Users/someone"],
  ["file:///Users/some%20one/My%20Home", "/Users/some one/My Home"],
  ["file://localhost/Users/someone", "/Users/someone"],
])("reads the backend's working folder %s as a path", (uri, path) => {
  expect(workingDirectoryFromUri(uri)).toBe(path);
});

it.each([null, "", "/Users/someone", "https://example.com/Users", "file://server/share"])(
  "refuses a missing or unusable working folder: %s",
  (uri) => {
    expect(() => workingDirectoryFromUri(uri)).toThrow("did not report a usable working folder");
  },
);

it("lets the backend unload a conversation it leaves", async () => {
  const { session, methods } = setup();
  await session.openInitial();
  await session.open("other");
  expect(methods()).toEqual([
    "thread/list", "thread/resume recent", "thread/unsubscribe recent", "thread/resume other",
  ]);
  // Opening it again leaves nothing to release.
  await session.open("other");
  expect(methods().filter((method) => method.startsWith("thread/unsubscribe"))).toHaveLength(1);
});

it("reopens the open conversation so a provider change reaches it, voice leaving and rejoining", async () => {
  const { session, methods, shell, selected } = setup();
  await session.openInitial();
  shell.length = 0;
  await session.reopen();
  expect(methods().slice(2)).toEqual(["thread/unsubscribe recent", "thread/resume recent"]);
  expect(shell).toEqual([{ type: "voice-leave" }, { type: "voice-on", threadId: "recent" }]);
  expect(selected).toHaveBeenLastCalledWith("recent", false);
});

it("replaces a still-empty conversation when reopening it", async () => {
  let starts = 0;
  const { session, methods, selected } = setup(async (method, params) => {
    if (method === "thread/resume" && params.threadId === "new") {
      throw new Error("no rollout found for thread id new");
    }
    if (method === "thread/start" && ++starts === 2) return { thread: { id: "newer" } };
  });
  await session.startNew();
  await session.reopen();
  expect(methods()).toEqual([
    "thread/start", "thread/unsubscribe new", "thread/resume new", "thread/start",
  ]);
  expect(selected).toHaveBeenLastCalledWith("newer", true);
});

it("keeps a reopen error when the conversation has history", async () => {
  const { session, methods, shell } = setup(async (method, params) => {
    if (method === "thread/resume" && params.threadId === "recent" && reopening) {
      throw new Error("connection lost");
    }
  });
  let reopening = false;
  await session.openInitial();
  reopening = true;
  await expect(session.reopen()).rejects.toThrow("connection lost");
  reopening = false;
  await session.reopen();
  expect(methods().slice(2)).toEqual([
    "thread/unsubscribe recent", "thread/resume recent",
    "thread/resume recent",
  ]);
  expect(shell.at(-1)).toEqual({ type: "voice-on", threadId: "recent" });
});

it("keeps the reusable empty conversation subscribed until it has a message", async () => {
  const { session, methods, selected, shell, empty } = setup();
  await session.startNew();
  await session.open("other");
  expect(methods()).toEqual(["thread/start", "thread/resume other"]);
  await session.open("new", { fresh: true });
  expect(methods()).toEqual(["thread/start", "thread/resume other", "thread/unsubscribe other"]);
  expect(selected).toHaveBeenLastCalledWith("new", true);
  expect(shell.at(-1)).toEqual({ type: "voice-on", threadId: "new" });
  empty.delete("new"); // The first accepted message is now in its saved history.
  await session.open("other");
  expect(methods().slice(3)).toEqual(["thread/unsubscribe new", "thread/resume other"]);
});

it("releases a retained blank whose first message completed after it was left", async () => {
  const { session, methods, empty } = setup();
  await session.startNew();
  await session.open("other");
  empty.delete("new");
  await session.open("third");
  expect(methods().slice(2)).toEqual([
    "thread/unsubscribe new", "thread/unsubscribe other", "thread/resume third",
  ]);
});

it.each(["B", "A"])("releases a superseded resume before opening %s", async (destination) => {
  let finish!: () => void;
  const pending = new Promise<void>((resolve) => { finish = resolve; });
  const { session, methods, shell } = setup(async (method, params) => {
    if (method === "thread/resume" && params.threadId === "A") await pending;
  });
  const first = session.open("A");
  const second = session.open("B");
  const last = destination === "A" ? session.open("A") : second;
  finish();
  await Promise.all([first, second, last]);
  expect(methods()).toEqual(["thread/resume A", "thread/unsubscribe A", `thread/resume ${destination}`]);
  expect(shell).toEqual([{ type: "voice-on", threadId: destination }]);
});

it.each(["switch", "stop"])("does not replace an empty conversation after a %s overtakes reopen", async (action) => {
  let reject!: (error: Error) => void;
  let entered!: () => void;
  const resuming = new Promise<void>((resolve) => { entered = resolve; });
  const pending = new Promise<never>((_, fail) => { reject = fail; });
  const { session, methods, selected } = setup(async (method, params) => {
    if (method === "thread/resume" && params.threadId === "new") {
      entered();
      return pending;
    }
  });
  await session.startNew();
  const reopening = session.reopen().catch(() => {});
  await resuming;
  const switching = action === "switch" ? session.open("other") : session.stop();
  reject(new Error("no rollout found for thread id new"));
  await Promise.all([reopening, switching]);
  expect(methods().filter((method) => method === "thread/start")).toHaveLength(1);
  expect(selected).toHaveBeenLastCalledWith(action === "switch" ? "other" : "new", action === "stop");
});

it("reports an unsubscribe failure and retries it before reloading", async () => {
  let fail = true;
  const { session, methods } = setup(async (method) => {
    if (method === "thread/unsubscribe" && fail) throw new Error("unsubscribe failed");
  });
  await session.openInitial();
  await expect(session.reopen()).rejects.toThrow("unsubscribe failed");
  expect(methods()).toEqual(["thread/list", "thread/resume recent", "thread/unsubscribe recent"]);
  fail = false;
  await session.reopen();
  expect(methods().slice(3)).toEqual(["thread/unsubscribe recent", "thread/resume recent"]);
});

it("releases a replacement when the page stops during its creation", async () => {
  let finish!: (reply: unknown) => void;
  let entered!: () => void;
  let starts = 0;
  const replacing = new Promise<void>((resolve) => { entered = resolve; });
  const pending = new Promise<unknown>((resolve) => { finish = resolve; });
  const { session, methods, selected, shell } = setup(async (method) => {
    if (method === "thread/resume") throw new Error("no rollout found for thread id new");
    if (method === "thread/start" && ++starts === 2) {
      entered();
      return pending;
    }
  });
  await session.startNew();
  const reopening = session.reopen();
  await replacing;
  session.stop();
  finish({ thread: { id: "replacement" } });
  await reopening;
  expect(methods().at(-1)).toBe("thread/unsubscribe replacement");
  expect(selected.mock.calls).toEqual([["new", true]]);
  expect(shell.at(-1)).toEqual({ type: "voice-off" });
});

it("resumes a conversation created here once it has saved history", async () => {
  const { session, methods, selected, empty } = setup();
  await session.startNew();
  empty.delete("new");
  await session.reopen();
  expect(methods()).toEqual(["thread/start", "thread/unsubscribe new", "thread/resume new"]);
  expect(selected).toHaveBeenLastCalledWith("new", false);
});

it("checks a replacement's settings before rejoining voice", async () => {
  let starts = 0;
  const { session, shell, connection } = setup(async (method) => {
    if (method === "thread/resume") throw new Error("no rollout found for thread id new");
    if (method === "thread/start" && ++starts === 2) return { thread: { id: "replacement" }, cwd: "/elsewhere" };
  });
  await session.startNew();
  await session.reopen();
  expect(shell).toEqual([{ type: "voice-on", threadId: "new" }, { type: "voice-leave" }, { type: "voice-off" }]);
  expect(connection).toHaveBeenLastCalledWith({ kind: "failed", message: expect.stringContaining("/elsewhere"), retry: false });
});

it("reloads a released empty row when selected after its replacement failed", async () => {
  let starts = 0;
  const { session, methods, selected } = setup(async (method) => {
    if (method === "thread/resume") throw new Error("no rollout found for thread id new");
    if (method === "thread/start") {
      if (++starts === 2) throw new Error("start failed");
      if (starts === 3) return { thread: { id: "replacement" } };
    }
  });
  await session.startNew();
  await expect(session.reopen()).rejects.toThrow("start failed");
  await session.open("new", { fresh: true });
  expect(methods().slice(4)).toEqual(["thread/resume new", "thread/start"]);
  expect(selected).toHaveBeenLastCalledWith("replacement", true);
});

it("knows each conversation's mode from what the backend reports, in any mode", async () => {
  const workspace = { approvalPolicy: "on-request", approvalsReviewer: "auto_review",
    sandbox: { type: "workspaceWrite", writableRoots: [], networkAccess: false, excludeTmpdirEnvVar: false, excludeSlashTmp: false } };
  const { session, shell, modeChanged } = setup(async (method) => (method === "thread/resume" ? workspace : undefined));
  await session.open("old");
  // Voice runs in any mode.
  expect(shell).toEqual([{ type: "voice-on", threadId: "old" }]);
  expect(session.permissionMode("old")).toBe("workspace");
  expect(modeChanged).toHaveBeenCalledWith("old", "workspace");

  session.settingsUpdated("old", {
    approvalPolicy: "never", approvalsReviewer: "user", sandboxPolicy: { type: "dangerFullAccess" },
  });
  expect(session.permissionMode("old")).toBe("full");
});

it("gives a conversation the settings of the mode chosen for it", async () => {
  const { session, request } = setup();
  await session.open("old");
  await session.setPermissions("old", modeSettings("guarded"));
  expect(request).toHaveBeenLastCalledWith("thread/settings/update", {
    threadId: "old",
    approvalPolicy: "on-request",
    approvalsReviewer: "user",
    permissions: ":workspace",
  });
  // The RPC acknowledges the queue; it does not confirm applied settings.
  expect(session.permissionMode("old")).toBe("read-only");
  session.settingsUpdated("old", {
    approvalPolicy: "on-request", approvalsReviewer: "user",
    sandboxPolicy: { type: "workspaceWrite", writableRoots: [], networkAccess: false, excludeTmpdirEnvVar: false, excludeSlashTmp: false },
  });
  expect(session.permissionMode("old")).toBe("guarded");
});

it("retains the chosen mode when reloading an empty conversation needs a replacement", async () => {
  const { session, request } = setup(async (method) => {
    if (method === "thread/resume") throw new Error("no rollout found for thread id new");
  });
  await session.startNew();
  session.settingsUpdated("new", {
    approvalPolicy: "on-request", approvalsReviewer: "auto_review",
    sandboxPolicy: { type: "workspaceWrite", writableRoots: [], networkAccess: false, excludeTmpdirEnvVar: false, excludeSlashTmp: false },
  });
  await session.reopen();
  expect(request.mock.calls.filter(([method]) => method === "thread/start").at(-1)?.[1]).toEqual({
    cwd: HOME, approvalPolicy: "on-request", approvalsReviewer: "auto_review", permissions: ":workspace",
  });
});

it("does not let a late queue acknowledgement overwrite authoritative settings", async () => {
  let acknowledge!: (value: unknown) => void;
  const { session } = setup(async (method) => method === "thread/settings/update"
    ? new Promise((resolve) => { acknowledge = resolve; }) : undefined);
  await session.open("old");
  const change = session.setPermissions("old", modeSettings("guarded"));
  session.settingsUpdated("old", {
    approvalPolicy: "never", approvalsReviewer: "user", sandboxPolicy: { type: "dangerFullAccess" },
  });
  acknowledge({});
  await change;
  expect(session.permissionMode("old")).toBe("full");
});

it("keeps a configured profile and its exact policy when replacing an empty conversation", async () => {
  const { session, request } = setup(async (method) => {
    if (method === "thread/start") return {
      approvalPolicy: "never", activePermissionProfile: { id: "restricted", extends: ":read-only" },
    };
    if (method === "thread/resume") throw new Error("no rollout found for thread id new");
  });
  await session.startNew();
  await session.reopen();
  expect(request.mock.calls.filter(([method]) => method === "thread/start").at(-1)?.[1]).toEqual({
    cwd: HOME, approvalPolicy: "never", approvalsReviewer: "user", permissions: "restricted",
  });
});
