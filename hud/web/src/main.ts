import "./styles/tokens.css";
import "./styles/interaction.css";
import "./styles/surfaces.css";
import "./styles/chat.css";
import "./styles/tool-cards.css";
import "./styles/conversations.css";
import "./styles/context-card.css";
import "./styles/hud-layout.css";
import "./styles/context-menus.css";
import "./styles/attachments.css";
import "./styles/settings.css";
import "./styles/mailbox.css";
import "./styles/tasks.css";
import "./styles/task-view.css";
import { connectContextMenus } from "./menus/context-menu-policy";
import { connectPresentation } from "./presentation";
import { connectVoice } from "./voice";
import { Client } from "./client";
import { Conversation } from "./state/conversation";
import { ConversationHistory } from "./state/conversation-history";
import { Conversations } from "./state/conversations";
import { PendingMessages, type PendingMessage } from "./state/pending-messages";
import { Approvals, isApprovalRequest } from "./state/approvals";
import { Delegations, isFinished } from "./state/delegations";
import type { DelegationListResponse } from "./protocol/v2/DelegationListResponse";
import type { DelegationControlResponse } from "./protocol/v2/DelegationControlResponse";
import type { DelegationReadResponse } from "./protocol/v2/DelegationReadResponse";
import type { DelegationRespondParams } from "./protocol/v2/DelegationRespondParams";
import type { DelegationRespondResponse } from "./protocol/v2/DelegationRespondResponse";
import { CONTROL_TASK, OPEN_TASK, type TaskControlRequest } from "./components/ongoing-tasks";
import { showTaskView } from "./components/task-view";
import { Notices, notificationShell } from "./state/notices";
import { PAUSE_EVERYTHING, PauseSwitch } from "./state/pause";
import { snoozedText } from "./lib/snooze";
import { NextReminder } from "./state/next-reminder";
import { connectJtState } from "./state/jt-state";
import type { ScheduleListResponse } from "./protocol/v2/ScheduleListResponse";
import type { NoticeListResponse } from "./protocol/v2/NoticeListResponse";
import type { PauseReadResponse } from "./protocol/v2/PauseReadResponse";
import type { PauseSetResponse } from "./protocol/v2/PauseSetResponse";
import type { NoticeReadResponse } from "./protocol/v2/NoticeReadResponse";
import type { NoticeDismissResponse } from "./protocol/v2/NoticeDismissResponse";
import { CLOSE_MAILBOX, OPEN_NOTICE, READ_NOTICES, REMOVE_NOTICES, SNOOZE_NOTICE, UNDO_REMOVE, type SnoozeRequest } from "./components/jt-mailbox";
import { PRESENTATION_CHANGED } from "./menus/menu-surface";
import type { HudPresentation } from "./presentation";
import {
  APPROVAL_ANSWER, backgroundRequests, requestKey, RESPOND_REQUEST, type ApprovalAnswer,
} from "./components/jt-approval";
import { getAttachmentDataUrl } from "./attachments/attachment-payload-store";
import { connectDropZone } from "./attachments/drop-zone";
import { activeModalLayer } from "./lib/modal-layers";
import { SessionSwitch, workingDirectoryFromUri, type ConnectionState } from "./conversations/session-switch";
import "./components/jt-right-panel";
import "./components/jt-left-panel";
import "./lib/toast";
import { showConfirmDialog } from "./lib/confirm-dialog";
import { showInputDialog } from "./lib/input-dialog";
import { showToast } from "./lib/toast";
import { PERMISSION_SELECT, type ComposerSubmission, type JtComposer, type PermissionSelection } from "./components/jt-composer";
import { configuredPermissions, modeSettings, type ModeSettings, type PermissionMode } from "./conversations/permission-modes";
import type { LocalConfigReadResponse } from "./protocol/v2/LocalConfigReadResponse";
import type { JtChat } from "./components/jt-chat";
import { OPEN_MODEL_SETTINGS, OPEN_USAGE, type JtLeftPanel } from "./components/jt-left-panel";
import { showSettingsDialog } from "./settings/settings-dialog";
import { showUsageDialog } from "./usage/usage-dialog";
import type { ServerNotification } from "./protocol/ServerNotification";
import type { JtRightPanel } from "./components/jt-right-panel";
import type { RowAction } from "./components/jt-conversations";
import { saveStoredActiveConversation, type SectionId, type SectionSort } from "./conversations/page-state";
import type { ConversationRow } from "./state/conversations";
import type { EnvironmentInfoResponse } from "./protocol/v2/EnvironmentInfoResponse";
import type { ThreadVoiceAttachmentLimitsResponse } from "./protocol/v2/ThreadVoiceAttachmentLimitsResponse";

/// A question about a part of JT's drawing the user clicked, written by the shell.
type DrawingQuestion = { threadId: string; text: string };

declare global {
  interface Window {
    hudDrawing: { ask(question: DrawingQuestion): void };
  }
}

// A failed connection is shown in the recovery banner instead of the status line. A session
// resting after the provider's idle end looks idle, as a connected one does.
function connectionStatus(state: Exclude<ConnectionState, { kind: "failed" }>): string {
  switch (state.kind) {
    case "connecting": return "connecting…";
    case "connected":
    case "dormant":
      return "connected";
    case "reconnecting":
      return state.cause === "playback" ? "Audio playback failed — reconnecting…" : "Disconnected — reconnecting…";
    case "waitingForNetwork": return "Waiting for network…";
  }
}

// One page for the whole HUD: the conversation list on the left, the conversation on the
// right. Opening a conversation shows it at once; the voice session follows behind.
function run(): void {
  const disconnectMenus = connectContextMenus();
  import.meta.hot?.dispose(disconnectMenus);
  let threadId = "";

  const left = document.createElement("jt-left-panel") as JtLeftPanel;
  left.classList.add("sidebar");
  const right = document.createElement("jt-right-panel") as JtRightPanel;
  const disconnectPresentation = connectPresentation(left, right);
  import.meta.hot?.dispose(disconnectPresentation);
  connectVoice(left, right);
  connectJtState(left);

  const pendingMessages = new PendingMessages(() => {
    right.pending = pendingMessages.forThread(threadId);
    showStatus();
  });
  right.localImages = (clientId) => pendingMessages.localImages(clientId);
  const approvals = new Approvals(() => {
    right.approvals = approvals.forThread(threadId);
  });
  const delegations = new Delegations(
    (params) => client.request<DelegationListResponse>("delegation/list", params),
    () => {
      showTasks();
      left.delegations = right.delegations = delegations.byId();
      right.backgroundRequests = backgroundRequests(delegations.byId().values(), threadId);
      left.work = delegations.byThread();
    },
  );
  const showTasks = () => {
    right.tasks = [...delegations.ongoing(), ...delegations.settled(notices.all())];
  };
  // JT's inbox. JT.app posts a notification for an item only while the user is not looking at
  // its conversation: the panels are closed or show another one.
  const notices = new Notices(
    (params) => client.request<NoticeListResponse>("notice/list", params),
    (params) => client.request<NoticeDismissResponse>("notice/dismiss", params),
    notificationShell(),
    (id) => document.body.dataset.panelsOpen === "true" && id === threadId,
    () => {
      left.notices = notices.all();
      left.notificationPermission = notices.permission;
      left.removalUndoable = notices.holding();
      showTasks();
    },
    (error) => report(error),
  );
  // Pausing everything, heard by every client however it was made.
  const pause = new PauseSwitch(
    () => client.request<PauseReadResponse>("pause/read", {}),
    (params) => client.request<PauseSetResponse>("pause/set", params),
    () => {
      left.pause = right.pause = pause.pause;
      left.pauseSetting = right.pauseSetting = pause.setting;
    },
  );
  const reminder = new NextReminder(
    (params) => client.request<ScheduleListResponse>("schedule/list", params),
    () => {
      left.reminder = reminder.next;
      left.comingReminders = reminder.coming;
    },
  );
  const conversation = new Conversation(() => {
    const rows = conversation.rows();
    right.rows = rows;
    right.hasOlder = conversation.nextCursor !== null;
    pendingMessages.shown(new Set(rows.flatMap((row) =>
      row.kind === "item" && row.item.type === "userMessage" && row.item.clientId ? [row.item.clientId] : [])));
  });
  // A message sent here shows at once; until its record arrives the status line says so.
  let connectionText = "";
  const showStatus = () => {
    right.status = pendingMessages.sending(threadId) ? "Sending message…" : connectionText;
  };
  const setStatus = (text: string) => {
    connectionText = text;
    showStatus();
  };

  // The open Models dialog hears the account notices.
  const settingsListeners = new Set<(notification: ServerNotification) => void>();
  // An open task view hears its task's changes.
  const taskListeners = new Set<(notification: ServerNotification) => void>();
  const client = new Client(
    (notification) => {
      for (const listener of settingsListeners) listener(notification);
      for (const listener of taskListeners) listener(notification);
      // JT's backend refused something of this connection's; a request it was about is asked again.
      if (notification.method === "warning" && notification.params.threadId === null) {
        report(new Error(notification.params.message));
      }
      // Answered here or elsewhere, cancelled, or its turn ended.
      if (notification.method === "serverRequest/resolved") {
        approvals.remove(notification.params.requestId);
      }
      conversations.apply(notification);
      delegations.apply(notification);
      notices.apply(notification);
      pause.apply(notification);
      reminder.apply(notification);
      if (notification.method === "thread/settings/updated") {
        session.settingsUpdated(notification.params.threadId, notification.params.threadSettings);
      }
      // A conversation left meanwhile records its messages too; they are no longer at risk.
      if (notification.method === "item/completed" && notification.params.item.type === "userMessage" &&
          notification.params.item.clientId) {
        pendingMessages.recorded(notification.params.item.clientId);
      }
      // Only the conversation on screen feeds the transcript; a late line from one just
      // left stays out of it.
      if (!("threadId" in notification.params) || notification.params.threadId === threadId) {
        conversation.apply(notification);
      }
    },
    (request) => {
      if (isApprovalRequest(request)) {
        approvals.add(request);
        return;
      }
      client.respondError(request.id, `JT's HUD cannot answer "${request.method}"`);
      setStatus(`JT asked for "${request.method}", which this HUD cannot answer yet`);
    },
    (id, message) => {
      approvals.askAgain(id);
      report(new Error(message));
    },
  );
  const session = new SessionSwitch(
    client,
    (id, fresh) => show(id, fresh),
    (state) => {
      // While voice rests the composer stays open: a message sent then wakes it.
      right.ready = (state.kind === "connected" && state.threadId === threadId) || state.kind === "dormant";
      right.recovery = state.kind === "failed" ? { message: state.message, retry: state.retry } : null;
      if (state.kind !== "failed") setStatus(connectionStatus(state));
      if (state.kind === "connected") pendingMessages.voiceConnected(state.threadId);
    },
    (command) => window.webkit.messageHandlers.voice?.postMessage(command),
    (id) => pendingMessages.sessionEnded(id),
    (id) => conversations.isEmpty(id),
    () => defaultPermissionSettings(),
    (id) => {
      if (id === threadId) showPermission();
    },
  );
  // The mode the settings choose for new conversations, read once.
  let configuredPermission: Promise<ModeSettings> | null = null;
  let defaultPermission: PermissionMode | undefined;
  function defaultPermissionSettings(): Promise<ModeSettings> {
    configuredPermission ??= client.request<LocalConfigReadResponse>("config/read", {})
      .then(({ config }) => {
        const { mode, settings } = configuredPermissions(config);
        defaultPermission = mode;
        showPermission();
        return settings;
      })
      .catch((error: unknown) => {
        configuredPermission = null;
        throw error;
      });
    return configuredPermission;
  }
  // A change waiting for the backend, per conversation.
  const permissionChanges = new Set<string>();
  function showPermission(): void {
    right.permission = threadId
      ? {
          mode: session.permissionMode(threadId),
          defaultMode: defaultPermission,
          pending: permissionChanges.has(threadId),
        }
      : null;
  }
  right.addEventListener(PERMISSION_SELECT, (event) => {
    const { threadId: id, mode } = (event as CustomEvent<PermissionSelection>).detail;
    if (permissionChanges.has(id)) return;
    permissionChanges.add(id);
    showPermission();
    void (async () => {
      try {
        await session.setPermissions(id, mode === "default" ? await defaultPermissionSettings() : modeSettings(mode));
      } catch (error) {
        report(error);
      } finally {
        permissionChanges.delete(id);
        if (id === threadId) showPermission();
      }
    })();
  });
  window.hudConnection = {
    receive: ({ threadId, state }) => session.connectionChanged(threadId, state),
    ended: (id) => session.voiceEnded(id),
  };
  window.addEventListener("pagehide", () => session.stop());
  right.addEventListener("retry-realtime", () => session.retry());
  right.addEventListener(APPROVAL_ANSWER, (event) => {
    const { id, result } = (event as CustomEvent<ApprovalAnswer>).detail;
    client.respond(id, result);
    approvals.answered(id);
  });
  const conversations = new Conversations(client, () => {
    left.list = conversations.state();
  });
  left.list = conversations.state();
  document.body.append(left, right, document.createElement("jt-toast-host"));

  const chat = () => right.querySelector("jt-chat") as JtChat | null;
  const composer = () => right.querySelector("jt-composer") as JtComposer | null;
  const report = (error: unknown) => {
    showToast({ message: error instanceof Error ? error.message : String(error) });
  };

  const history = new ConversationHistory(
    conversation,
    (params) => client.request("thread/timeline/list", params),
    {
      setLoadingOlder: (loading) => { right.loadingOlder = loading; },
      setError: setStatus,
      capturePosition: () => chat()?.capturePosition(),
      showPosition: (position) => chat()?.showAnotherConversation(position),
      prepend: (update) => {
        const element = chat();
        if (element) {
          element.keepPlaceWhilePrepending(update);
        } else {
          update();
        }
      },
    },
  );

  /// Shows a conversation in both panels, and gives the composer the keyboard as a chat
  /// does when it loads.
  function show(id: string, empty = false): void {
    if (id === threadId) {
      return;
    }
    threadId = id;
    saveStoredActiveConversation(id);
    showPermission();
    pendingMessages.releaseKept(id);
    right.pending = pendingMessages.forThread(id);
    right.approvals = approvals.forThread(id);
    right.backgroundRequests = backgroundRequests(delegations.byId().values(), id);
    showStatus();
    composer()?.showThread(id);
    conversations.setActive(id, empty);
    void history.show(id);
    composer()?.focusField();
  }

  // A conversation that has no message yet is reused; otherwise a new one starts.
  let startingNew: Promise<void> | null = null;
  async function startNew(): Promise<void> {
    if (startingNew) return startingNew;
    if (threadId && conversations.isEmpty(threadId)) {
      return;
    }
    startingNew = (async () => {
      const empty = conversations.emptyThreadId;
      if (empty) {
        show(empty);
        await session.open(empty, { fresh: true });
      } else {
        await session.startNew();
      }
    })().finally(() => { startingNew = null; });
    return startingNew;
  }

  // Removing the shown conversation first moves to a new one.
  async function leaveIfShown(id: string): Promise<void> {
    if (id === threadId) {
      await startNew();
    }
  }

  async function act(action: RowAction, row: ConversationRow): Promise<void> {
    switch (action) {
      case "open":
        conversations.setUnread(row.id, false);
        if (row.archived) return;
        if (row.id !== threadId) show(row.id);
        await session.open(row.id, { fresh: conversations.isEmpty(row.id) });
        return;
      case "rename":
        await showInputDialog({
          title: "Rename conversation",
          defaultValue: row.draft ? "" : row.title,
          requireValue: true,
          requireChange: true,
          submit: async (name) => {
            await conversations.rename(row.id, name);
            return null;
          },
        });
        return;
      case "pin":
        await conversations.pin(row.id);
        return;
      case "unpin":
        await conversations.unpin(row.id);
        return;
      case "mark-unread":
        conversations.setUnread(row.id, true);
        return;
      case "mark-read":
        conversations.setUnread(row.id, false);
        return;
      case "archive":
        await leaveIfShown(row.id);
        await conversations.archive(row.id);
        showToast({
          message: "Conversation archived",
          actionLabel: "Undo",
          onAction: () => void conversations.unarchive(row.id).catch(report),
        });
        return;
      case "unarchive":
        await conversations.unarchive(row.id);
        return;
      case "delete": {
        const confirmed = await showConfirmDialog({
          title: "Delete conversation",
          message: `Delete "${row.title}"? This cannot be undone.`,
          confirmLabel: "Delete",
          danger: true,
        });
        if (!confirmed) {
          return;
        }
        await leaveIfShown(row.id);
        await conversations.delete(row.id);
        return;
      }
    }
  }

  left.addEventListener("row-action", (event) => {
    const { action, row } = (event as CustomEvent<{ action: RowAction; row: ConversationRow }>).detail;
    void act(action, row).catch(report);
  });
  left.addEventListener("new-conversation", () => void startNew().catch(report));
  left.addEventListener(OPEN_MODEL_SETTINGS, () => void showSettingsDialog({
    client,
    // Another provider reloads the open conversation on it; another model of the same
    // provider applies to its next turns.
    apply: async ({ model, providerChanged }) => {
      if (providerChanged) {
        await session.reopen();
      } else if (threadId && model) {
        await client.request("thread/settings/update", { threadId, model });
      }
    },
    // Voice connects again, on the new choice, with the conversation reopened.
    applyVoice: () => session.reopen(),
    openExternal: (url) => window.webkit.messageHandlers.externalLink?.postMessage({
      type: "open-link", url, target: "external",
    }),
    listen: (receive) => {
      settingsListeners.add(receive);
      return () => settingsListeners.delete(receive);
    },
  }).catch(report));
  left.addEventListener(OPEN_USAGE, () => void showUsageDialog({ client }).catch(report));
  left.addEventListener("load-more", () => void conversations.loadMore());
  left.addEventListener("search", (event) => void conversations.search((event as CustomEvent<string>).detail));
  left.addEventListener("show-archived", (event) => void conversations.setShowArchived((event as CustomEvent<boolean>).detail));
  left.addEventListener("sort-section", (event) => {
    const { section, sort } = (event as CustomEvent<{ section: SectionId; sort: SectionSort }>).detail;
    void conversations.setSort(section, sort);
  });
  left.addEventListener("reorder-section", (event) => {
    const { section, orderedIds } = (event as CustomEvent<{ section: SectionId; orderedIds: string[] }>).detail;
    void conversations.reorderSection(section, orderedIds);
  });

  /// One message to the backend, with its files, under the id its record will carry.
  function deliver(message: Pick<PendingMessage, "clientId" | "threadId" | "text" | "attachments" | "clicked">): Promise<unknown> {
    return client.request("thread/voice/appendText", {
      threadId: message.threadId,
      clientUserMessageId: message.clientId,
      text: message.text,
      role: "user",
      requestResponse: true,
      clicked: message.clicked || undefined,
      attachments: message.attachments.length === 0 ? undefined : message.attachments.map((attachment) => ({
        name: attachment.fileName,
        mimeType: attachment.mimeType,
        data: getAttachmentDataUrl(attachment) ?? "",
      })),
    });
  }

  /// While the message's conversation rests, the message wakes voice and waits until it is
  /// connected: false when its voice session ended first, and the message shows as not sent.
  /// Null when voice is not resting, so the message goes now.
  function waitForVoice(message: Pick<PendingMessage, "clientId" | "threadId">): Promise<boolean> | null {
    return session.wake(message.threadId) ? pendingMessages.hold(message.clientId) : null;
  }

  right.addEventListener("send", (event) => {
    const submission = (event as CustomEvent<ComposerSubmission>).detail;
    const field = event.target as JtComposer;
    const clientId = crypto.randomUUID();
    pendingMessages.add({
      clientId,
      threadId: submission.threadId,
      text: submission.text,
      attachments: submission.attachments,
      time: Date.now(),
    });
    chat()?.followSent();
    const waiting = waitForVoice({ clientId, threadId: submission.threadId });
    void (async () => {
      try {
        if (waiting && !(await waiting)) {
          // The composer lets go of it: the chat's "Not sent" row, with its Retry, carries it now.
          field.accept(submission);
          return;
        }
        await deliver({ clientId, ...submission });
      } catch (error) {
        pendingMessages.refused(clientId);
        field.fail(submission, error instanceof Error ? error.message : String(error));
        if (submission.threadId !== threadId) {
          showToast({ message: "A message failed to send in another conversation" });
        }
        return;
      }
      pendingMessages.accepted(clientId);
      conversations.messageAccepted(submission.threadId);
      field.accept(submission);
    })();
  });

  /// The user clicked a part of JT's drawing: the question about it goes as their next message,
  /// and what is typed in the composer stays there.
  async function askAboutDrawing({ threadId: drawnIn, text }: DrawingQuestion): Promise<void> {
    if (drawnIn !== threadId || !right.ready) return;
    const message = { clientId: crypto.randomUUID(), threadId: drawnIn, text, attachments: [], clicked: true };
    pendingMessages.add({ ...message, time: Date.now() });
    chat()?.followSent();
    const waiting = waitForVoice(message);
    if (waiting && !(await waiting)) return;
    try {
      await deliver(message);
    } catch (error) {
      pendingMessages.refused(message.clientId);
      report(error);
      return;
    }
    pendingMessages.accepted(message.clientId);
    conversations.messageAccepted(drawnIn);
  }
  window.hudDrawing = { ask: (question) => void askAboutDrawing(question) };

  // A message whose voice session ended first is sent again, under a new id, once voice is back;
  // voice resting since then wakes for it.
  right.addEventListener("retry-pending", (event) => {
    if (!right.ready) return;
    const retried = pendingMessages.retry((event as CustomEvent<string>).detail, crypto.randomUUID());
    if (!retried) return;
    const waiting = waitForVoice(retried);
    void (async () => {
      if (waiting && !(await waiting)) return;
      try {
        await deliver(retried);
      } catch (error) {
        pendingMessages.refused(retried.clientId);
        report(error);
        return;
      }
      pendingMessages.accepted(retried.clientId);
    })();
  });

  const disconnectDropZone = connectDropZone({
    zone: right,
    accepting: () => !activeModalLayer(),
    textField: () => composer()?.field ?? null,
    onFiles: (files) => composer()?.addFiles(files),
    onText: (text) => composer()?.pasteText(text),
  });
  import.meta.hot?.dispose(disconnectDropZone);

  right.addEventListener("load-older", () => void history.loadOlder());

  /// The user's answer to a request background work waits on. When it is refused, as one to a draft
  /// that changed meanwhile, the work is shown as it now stands.
  async function respondTo(params: DelegationRespondParams): Promise<DelegationRespondResponse> {
    try {
      return await client.request<DelegationRespondResponse>("delegation/respond", params);
    } catch (refused) {
      const { delegation } = await client.request<DelegationReadResponse>("delegation/read", { id: params.id });
      delegations.apply({ method: "delegation/updated", params: { delegation } });
      throw refused;
    }
  }

  // A task's row in Ongoing tasks, its card in the chat or its item in the mailbox opens its view.
  const openTaskView = (event: Event) => {
    const id = (event as CustomEvent<string>).detail;
    const task = delegations.byId().get(id);
    // Looking at work that has ended is reading its news.
    if (task && isFinished(task)) {
      for (const notice of notices.all()) {
        if (notice.delegationId === id && !notice.read) void readNotice(notice.id).catch(report);
      }
    }
    void showTaskView({
      id,
      known: delegations.byId().get(id) ?? delegations.ongoing().find((delegation) => delegation.id === id),
      read: (params) => client.request<DelegationReadResponse>("delegation/read", params),
      control: (params) => client.request<DelegationControlResponse>("delegation/control", params),
      respond: respondTo,
      listen: (receive) => {
        taskListeners.add(receive);
        return () => taskListeners.delete(receive);
      },
    }).catch(report);
  };
  left.addEventListener(OPEN_TASK, openTaskView);
  right.addEventListener(OPEN_TASK, openTaskView);

  // A control given from a task's row in Ongoing tasks, such as handing control back.
  right.addEventListener(CONTROL_TASK, (event) => {
    const request = (event as CustomEvent<TaskControlRequest>).detail;
    void client.request<DelegationControlResponse>("delegation/control", request).catch(report);
  });

  // An option chosen for a background request, on its mailbox row or in the approval panel. Its
  // buttons wait while the answer is sent; a refusal, such as one answered meanwhile, is shown.
  // The work's change arrives as `delegation/updated`.
  const answering = new Set<string>();
  const showAnswering = () => { left.answering = right.answering = new Set(answering); };
  const answer = (event: Event) => {
    const params = (event as CustomEvent<DelegationRespondParams>).detail;
    const key = requestKey(params.id, params.requestId);
    if (answering.has(key)) return;
    answering.add(key);
    showAnswering();
    void respondTo(params)
      .catch(report)
      .finally(() => {
        answering.delete(key);
        showAnswering();
      });
  };
  left.addEventListener(RESPOND_REQUEST, answer);
  right.addEventListener(RESPOND_REQUEST, answer);

  // "Pause everything" or "Resume everything", in Ongoing tasks or the Settings menu.
  const togglePause = (event: Event) => void pause.toggle((event as CustomEvent<boolean>).detail).catch(report);
  left.addEventListener(PAUSE_EVERYTHING, togglePause);
  right.addEventListener(PAUSE_EVERYTHING, togglePause);

  async function readNotice(id: string): Promise<void> {
    if (notices.get(id)?.read) return;
    const { notice } = await client.request<NoticeReadResponse>("notice/read", { id });
    notices.update(notice);
  }

  /// Opening an item reads it and shows its conversation.
  async function openNotice(id: string, conversationId: string | null): Promise<void> {
    await readNotice(id);
    const thread = conversationId ?? notices.get(id)?.threadId ?? null;
    if (!thread) return;
    if (thread !== threadId) show(thread);
    await session.open(thread, { fresh: conversations.isEmpty(thread) });
  }
  left.addEventListener(OPEN_NOTICE, (event) => {
    const id = (event as CustomEvent<string>).detail;
    void openNotice(id, notices.get(id)?.threadId ?? null).catch(report);
  });
  left.addEventListener(READ_NOTICES, (event) => {
    // One at a time: a long mailbox does not flood the backend.
    void (async () => {
      for (const id of (event as CustomEvent<string[]>).detail) await readNotice(id);
    })().catch(report);
  });
  left.addEventListener(REMOVE_NOTICES, (event) => {
    left.mailboxNote = "";
    notices.removeSoon((event as CustomEvent<string[]>).detail);
  });
  // The item leaves with `notice/removed` and comes back with `notice/updated`, new again.
  left.addEventListener(SNOOZE_NOTICE, (event) => {
    const { id, until } = (event as CustomEvent<SnoozeRequest>).detail;
    void client.request("notice/snooze", { id, until: Math.floor(until.getTime() / 1000) })
      .then(() => {
        left.mailboxNote = snoozedText(until);
      })
      .catch(report);
  });
  left.addEventListener(UNDO_REMOVE, () => notices.keepHeld());
  // With the mailbox goes its Undo, so what was taken off is dismissed now.
  left.addEventListener(CLOSE_MAILBOX, () => {
    left.mailboxNote = "";
    notices.removeHeld();
  });
  window.addEventListener("pagehide", () => notices.removeHeld());
  window.hudNotices = {
    open: (id, conversationId) => {
      if (conversationId ?? notices.get(id)?.threadId) {
        void openNotice(id, conversationId).catch(report);
        return;
      }
      // An item of no conversation, such as a reminder, opens in the mailbox.
      left.openMailbox(id);
      void readNotice(id).catch(report);
    },
    openInbox: () => left.openMailbox(),
  };
  // Whether JT.app may post can change in System Settings while the HUD is away.
  const refreshNotificationPermission = () => void notices.refreshPermission().catch(report);
  window.addEventListener("focus", refreshNotificationPermission);
  document.addEventListener(PRESENTATION_CHANGED, (event) => {
    if (!(event as CustomEvent<HudPresentation>).detail.panelsOpen) return;
    refreshNotificationPermission();
    // A reminder set in another client, or due while the HUD was away. Nothing to read before startup.
    if (started) void reminder.load();
  });

  let started = false;
  // Startup uses the same session owner as subsequent switches, so recovery applies.
  async function open(): Promise<void> {
    setStatus("connecting…");
    await client.request("initialize", {
      clientInfo: { name: "jt-hud", title: "JT HUD", version: "0.0.0" },
      capabilities: { experimentalApi: true },
    });
    client.notify("initialized");
    const environment = await client.request<EnvironmentInfoResponse>("environment/info", { environmentId: "local" });
    session.useWorkingDirectory(workingDirectoryFromUri(environment.cwd));
    right.attachmentLimits = await client.request<ThreadVoiceAttachmentLimitsResponse>(
      "thread/voice/attachmentLimits", {});
    await conversations.load();
    // Ongoing tasks are not needed to open a conversation.
    void delegations.load().then(() => delegations.loadKnown()).catch(report);
    // What waited while JT.app was closed is listed, never announced.
    void notices.load().catch(report);
    void pause.load().catch(report);
    started = true;
    void reminder.load();
    refreshNotificationPermission();

    // Reopened conversations need the configured Default label too. A failed read must
    // not grant Full Access; starting a new conversation retries the read.
    void defaultPermissionSettings().catch(report);
    await session.openInitial();
  }

  open().catch((error) => setStatus(`failed: ${error.message}`));
}

run();
