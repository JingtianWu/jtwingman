import type { Client } from "../client";
import type { LocalThreadResumeResponse } from "../protocol/v2/LocalThreadResumeResponse";
import type { LocalThreadSettings } from "../protocol/v2/LocalThreadSettings";
import type { LocalThreadStartParams } from "../protocol/v2/LocalThreadStartParams";
import type { LocalThreadStartResponse } from "../protocol/v2/LocalThreadStartResponse";
import type { ThreadListResponse } from "../protocol/v2/ThreadListResponse";
import { loadStoredActiveConversation } from "./page-state";
import { modeOf, modeSettings, type ModeSettings, type PermissionMode } from "./permission-modes";

/// What the connection means for the user; Retry is offered only when it can act.
export type ConnectionState =
  | { kind: "connecting" }
  | { kind: "connected"; threadId: string }
  | { kind: "reconnecting"; cause: "disconnected" | "playback" }
  | { kind: "waitingForNetwork" }
  // The provider ended the session for idleness; it rests until the user next talks or types.
  | { kind: "dormant" }
  | { kind: "failed"; message: string; retry: boolean };
/// The shell owns the voice session, so its recovery keeps time while the page is hidden.
export type ShellVoiceCommand =
  | { type: "voice-on"; threadId: string }
  | { type: "voice-retry" }
  // Moving to another conversation: the session stops, the microphone stays for the next one.
  | { type: "voice-leave" }
  | { type: "voice-off" };
type EffectiveSettings = Pick<LocalThreadStartResponse & LocalThreadResumeResponse,
  "cwd" | "approvalPolicy" | "approvalsReviewer" | "sandbox"> &
  Partial<Pick<LocalThreadStartResponse, "activePermissionProfile">>;

/// A new conversation's settings: JT's working folder and the configured permission mode.
function startSettings(cwd: string, settings: ModeSettings) {
  return { cwd, ...settings } satisfies Pick<LocalThreadStartParams, "cwd" | "approvalPolicy" | "approvalsReviewer" | "permissions">;
}

/// The reply reports the conversation's effective settings; a loaded conversation can
/// keep its own folder instead of the requested one.
function settingsProblem(reply: EffectiveSettings, cwd: string): string | null {
  return reply.cwd === cwd ? null
    : `Voice is off: this conversation did not get JT's working folder (${reply.cwd})`;
}

/// Reads the backend's file URI as a path; JT cannot choose a working folder without it.
export function workingDirectoryFromUri(uri: string | null): string {
  let url: URL | null = null;
  try {
    url = uri === null ? null : new URL(uri);
  } catch {
    // Reported below with the value received.
  }
  if (!url || url.protocol !== "file:" || (url.host !== "" && url.host !== "localhost")) {
    throw new Error(`The backend did not report a usable working folder: ${uri}`);
  }
  return decodeURIComponent(url.pathname);
}

// Opens the selected conversation and asks the shell for its voice session.
export class SessionSwitch {
  private wanted: string | null = null;
  // The conversation last selected, retained on failure so reopening can be retried.
  private selected: { threadId: string; fresh: boolean } | null = null;
  private subscribed = new Set<string>();
  // The conversation voice was asked for, until it is turned off or another is chosen.
  // A selection still being resumed is not it: the backend has not loaded that conversation.
  private voiceThread: string | null = null;
  // The shell last reported the voice conversation's session as resting.
  private resting = false;
  private generation = 0;
  private switching: Promise<void> | null = null;
  private workingDirectory: string | null = null;
  // The latest start or resume check per conversation: null when its settings matched.
  private settingsChecks = new Map<string, string | null>();
  // Each conversation's permission mode, as the backend last reported it.
  private permissions = new Map<string, { mode: PermissionMode; settings: ModeSettings }>();

  constructor(
    private client: Client,
    private onSelected: (threadId: string, fresh: boolean) => void,
    private onConnection: (state: ConnectionState) => void,
    private shell: (command: ShellVoiceCommand) => void,
    /// A conversation's voice session ended: what it took and did not record yet is lost.
    private onVoiceEnded: (threadId: string) => void = () => {},
    /// The page retains one empty conversation and its draft; it has no saved copy to resume.
    private isEmpty: (threadId: string) => boolean = () => false,
    /// The permission mode the settings choose for new conversations.
    private defaultSettings: () => Promise<ModeSettings> = async () => modeSettings("full"),
    /// A conversation's permission mode changed.
    private onModeChanged: (threadId: string, mode: PermissionMode) => void = () => {},
  ) {}

  async openInitial(): Promise<void> {
    const saved = loadStoredActiveConversation();
    if (saved) {
      try {
        await this.open(saved);
        return;
      } catch (error) {
        // Only an unavailable saved thread falls back. Connection and voice errors
        // must remain visible rather than opening a different conversation.
        const message = error instanceof Error ? error.message : String(error);
        if (message !== `no rollout found for thread id ${saved}` &&
            message !== `session ${saved} is archived. Use \`thread/unarchive\` to unarchive it first.`) {
          throw error;
        }
      }
    }
    const listed = await this.client.request<ThreadListResponse>("thread/list", {
      limit: 1, sortKey: "recency_at", sortDirection: "desc", archived: false,
    });
    if (listed.data[0]) {
      await this.open(listed.data[0].id);
    } else {
      await this.startNew();
    }
  }

  /// The shell chooses the folder by starting the backend in it; the page learns it once.
  useWorkingDirectory(path: string): void {
    this.workingDirectory = path;
  }

  private get cwd(): string {
    if (this.workingDirectory === null) throw new Error("JT's working folder is not known yet");
    return this.workingDirectory;
  }

  private async startParams() {
    return startSettings(this.cwd, await this.defaultSettings());
  }

  private checkSettings(threadId: string, reply: EffectiveSettings): void {
    this.settingsChecks.set(threadId, settingsProblem(reply, this.cwd));
    this.noteSettings(threadId, reply);
  }

  private noteSettings(threadId: string, reply: Omit<EffectiveSettings, "cwd">): void {
    const mode = modeOf({ ...reply, sandbox: reply.sandbox.type });
    const previous = this.permissions.get(threadId)?.mode;
    this.permissions.set(threadId, {
      mode,
      settings: {
        approvalPolicy: reply.approvalPolicy,
        approvalsReviewer: reply.approvalsReviewer,
        permissions: reply.activePermissionProfile?.id ?? modeSettings(mode).permissions,
      },
    });
    if (previous !== mode) this.onModeChanged(threadId, mode);
  }

  /// The conversation's permission mode, once the backend has reported it.
  permissionMode(threadId: string): PermissionMode | undefined {
    return this.permissions.get(threadId)?.mode;
  }

  /// Queues the conversation's permissions for later steps and turns.
  async setPermissions(threadId: string, settings: ModeSettings): Promise<void> {
    await this.client.request("thread/settings/update", { threadId, ...settings });
    // The reply only acknowledges the queue; settingsUpdated confirms what was applied.
  }

  /// The backend reports a conversation's settings, from here or another client.
  settingsUpdated(
    threadId: string,
    settings: Pick<LocalThreadSettings, "approvalPolicy" | "approvalsReviewer" | "sandboxPolicy"> &
      Partial<Pick<LocalThreadSettings, "activePermissionProfile">>,
  ): void {
    this.noteSettings(threadId, { ...settings, sandbox: settings.sandboxPolicy });
  }

  /// The shell's report for a conversation; one already left is ignored.
  connectionChanged(threadId: string, state: ConnectionState): void {
    if (threadId !== this.voiceThread) return;
    this.resting = state.kind === "dormant";
    this.onConnection(state);
  }

  /// The shell lost a conversation's voice session.
  voiceEnded(threadId: string): void {
    this.onVoiceEnded(threadId);
  }

  retry(): void {
    if (this.voiceThread && !this.switching) this.shell({ type: "voice-retry" });
  }

  /// A message typed for a conversation whose voice rests wakes it. True when the message must
  /// wait until voice is connected again.
  wake(threadId: string): boolean {
    if (threadId !== this.voiceThread || !this.resting) return false;
    this.retry();
    return true;
  }

  stop(): void {
    const threadId = this.voiceThread;
    this.voiceThread = null;
    this.resting = false;
    this.generation += 1;
    this.wanted = null;
    this.switching = null;
    if (threadId) this.onVoiceEnded(threadId);
    this.shell({ type: "voice-off" });
  }

  /// An empty conversation created in this page has no rollout to resume yet.
  async open(threadId: string, options: { fresh?: boolean } = {}): Promise<void> {
    if (threadId === this.wanted) {
      if (this.switching) return this.switching;
      // The shell tries again only when nothing is running or scheduled.
      if (this.voiceThread === threadId) this.shell({ type: "voice-on", threadId });
      return;
    }
    await this.switchTo(threadId, options);
  }

  async startNew(): Promise<string> {
    const started = await this.client.request<LocalThreadStartResponse>("thread/start", await this.startParams());
    this.subscribed.add(started.thread.id);
    this.checkSettings(started.thread.id, started);
    await this.switchTo(started.thread.id, { fresh: true });
    return started.thread.id;
  }

  /// Opens the selected conversation again so changed settings reach it: the backend reloads a
  /// conversation nothing holds on the provider now chosen. One still empty has nothing to
  /// resume, so a new one replaces it.
  async reopen(): Promise<void> {
    const selected = this.selected;
    if (!selected) return;
    await this.switchTo(selected.threadId, { fresh: selected.fresh, reload: true });
  }

  /// Lets the backend unload a conversation this page no longer shows, so it can reload on
  /// new settings when opened again.
  private async release(threadId: string): Promise<void> {
    await this.client.request("thread/unsubscribe", { threadId });
    this.subscribed.delete(threadId);
  }

  private switchTo(threadId: string, options: { fresh?: boolean; reload?: boolean }): Promise<void> {
    // A conversation that is reconnecting is left too; the shell stops it before the next start.
    const previousThread = this.voiceThread;
    const previousSwitch = this.switching;
    this.voiceThread = null;
    this.resting = false;
    const generation = ++this.generation;
    const current = () => generation === this.generation;
    this.wanted = threadId;
    if (previousThread) {
      this.onVoiceEnded(previousThread);
      this.shell({ type: "voice-leave" });
    }
    this.onConnection({ kind: "connecting" });
    this.switching = (async () => {
      try {
        // Finish an earlier attachment and its cleanup before attaching again, including
        // when the user returns to the same conversation while its resume is pending.
        if (previousSwitch) await previousSwitch.catch(() => {});
        if (!current()) {
          if (options.fresh && !this.isEmpty(threadId)) await this.release(threadId);
          return;
        }
        for (const subscribed of this.subscribed) {
          // A retained blank may have received its first message after we left it.
          if (!(options.reload && subscribed === threadId) &&
              (subscribed === threadId || this.isEmpty(subscribed))) continue;
          await this.release(subscribed);
          if (!current()) {
            if (options.fresh && !this.isEmpty(threadId)) await this.release(threadId);
            return;
          }
        }
        let fresh = options.fresh ?? false;
        if (!fresh || options.reload || !this.subscribed.has(threadId)) {
          try {
            const resumed = await this.client.request<LocalThreadResumeResponse>(
              "thread/resume", { threadId, cwd: this.cwd });
            this.subscribed.add(threadId);
            this.checkSettings(threadId, resumed);
            fresh = false;
          } catch (error) {
            const message = error instanceof Error ? error.message : String(error);
            if (!current() || !options.fresh || message !== `no rollout found for thread id ${threadId}`) {
              throw error;
            }
            // An empty conversation has no saved copy, but keeps its chosen mode on reload.
            const settings = this.permissions.get(threadId)?.settings;
            const params = settings ? startSettings(this.cwd, settings) : await this.startParams();
            const started = await this.client.request<LocalThreadStartResponse>("thread/start", params);
            threadId = started.thread.id;
            this.subscribed.add(threadId);
            this.checkSettings(threadId, started);
            fresh = true;
          }
        }
        if (!current()) {
          await this.release(threadId);
          return;
        }
        this.wanted = threadId;
        this.selected = { threadId, fresh };
        this.onSelected(threadId, fresh);
        this.turnOnVoice(threadId);
      } catch (error) {
        if (current()) this.wanted = null;
        throw error;
      }
    })().finally(() => {
      if (current()) this.switching = null;
    });
    return this.switching;
  }

  private turnOnVoice(threadId: string): void {
    // Every path to voice passes here, including reopening an empty conversation, which has
    // no reply of its own to check.
    const problem = this.settingsChecks.has(threadId)
      ? this.settingsChecks.get(threadId)
      : "Voice is off: this conversation's settings were not confirmed";
    if (problem) {
      // Choosing the conversation again resumes it and checks again.
      this.onConnection({ kind: "failed", message: problem, retry: false });
      this.wanted = null;
      this.shell({ type: "voice-off" });
      return;
    }
    this.voiceThread = threadId;
    this.shell({ type: "voice-on", threadId });
  }
}
