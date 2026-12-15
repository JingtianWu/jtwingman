import { html, LitElement, nothing, type PropertyValues } from "lit";
import { customElement, property, state } from "lit/decorators.js";
import { repeat } from "lit/directives/repeat.js";
import { renderChatHistoryBoundary } from "../chat/chat-history-boundary.ts";
import { renderChatTimestamp } from "../chat/chat-message-timestamp.ts";
import { renderMessageMarkdown } from "../chat/chat-message-text.ts";
import {
  handleChatScroll,
  captureChatSessionScrollPosition,
  type ChatSessionScrollPosition,
  handleChatScrollTakeover,
  resetChatScroll,
  scheduleChatScroll,
  type ChatScrollHost,
  type RenderLifecycle,
} from "../chat/scroll.ts";
import { renderCopyButton } from "../lib/copy-button.ts";
import { icons } from "../lib/icons.ts";
import { handleMarkdownCodeBlockClick } from "../markdown/markdown-code-blocks.ts";
import { markdownBlocks } from "../markdown/markdown-blocks.ts";
import { handleMarkdownTableInteraction } from "../markdown/markdown-tables.ts";
import { getAttachmentPreviewUrl } from "../attachments/attachment-payload-store.ts";
import { isImageAttachment } from "../attachments/attachment-types.ts";
import { showFilePreview } from "../attachments/file-preview.ts";
import { showImageViewer } from "../attachments/image-viewer.ts";
import { resolveAttachmentFileIcon } from "../attachments/attachment-file-icon.ts";
import {
  renderMessageFiles,
  renderMessageImages,
  renderMessageVideoPreviews,
  type ShownFile,
  type ShownImage,
} from "../attachments/sent-attachments.ts";
import { parseStoredMessage, storedFileUrl } from "../attachments/stored-attachments.ts";
import { handleTranscriptContextMenu, removeReplyContextMenu } from "../menus/chat-context-menu";
import { announceMenu } from "../menus/menu-surface";
import type { Row } from "../state/conversation.ts";
import type { Delegation } from "../protocol/v2/Delegation";
import {
  delegationIdOf,
  isTaskCard,
  renderActivityGroup,
  renderTaskCard,
  renderToolCard,
  type ToolRenderOptions,
} from "../chat/chat-tool-cards.ts";
import { filesIn, linksIn, renderFileCards, renderLinkCards, renderToolResults } from "../chat/result-cards.ts";
import { toolCardFromItem, type ToolCard } from "../chat/tool-cards.ts";
import type { LocalImage, PendingMessage } from "../state/pending-messages.ts";

/// What a user message shows: its pictures and files above its typed text.
type Shown = { text: string; images: ShownImage[]; files: ShownFile[] };

/// Every message stands alone with its own footer.
type Group = {
  key: string;
  role: "user" | "assistant";
  time: number | null;
  text: string;
  live: boolean;
  shown?: Shown;
  /// A message shown at send, before its record.
  pending?: PendingMessage;
};

/// A run of tool calls between messages, or one task card.
type ToolRun = { kind: "tools"; key: string; cards: ToolCard[] };

type Entry = ({ kind: "message" } & Group) | ToolRun;

/// Older history is fetched this far before the reader reaches the top.
const HISTORY_PREFETCH_EDGE_PX = 1200;

/// A recorded message, showing the page's own copy of each picture it sent from here so the
/// pictures do not flash while the stored copies load.
function storedShown(item: Extract<Extract<Row, { kind: "item" }>["item"], { type: "userMessage" }>, localImages?: LocalImage[]): Shown {
  const message = parseStoredMessage(item.content);
  const unused = [...(localImages ?? [])];
  return {
    text: message.text,
    images: message.images.map((image) => {
      const local = unused.findIndex((candidate) => candidate.name === image.name);
      const src = local < 0 ? storedFileUrl(image.path) : unused.splice(local, 1)[0]!.src;
      return { src, name: image.name, path: image.path };
    }),
    files: message.files.map((file) => ({
      name: file.name,
      mimeType: file.mimeType,
      path: file.path,
      fullTextPath: file.fullTextPath,
      failure: file.failure,
      pastedText: file.pastedText,
    })),
  };
}

function pendingShown(message: PendingMessage): Shown {
  const images = message.attachments.filter((attachment) => attachment.origin !== "paste" && isImageAttachment(attachment));
  const files = message.attachments.filter((attachment) => !images.includes(attachment));
  return {
    text: message.text,
    images: images.flatMap((image) => {
      const src = getAttachmentPreviewUrl(image);
      return src ? [{ src, name: image.fileName }] : [];
    }),
    files: files.map((file) => ({
      name: file.fileName,
      mimeType: file.mimeType,
      pastedText: file.origin === "paste",
      localId: file.id,
    })),
  };
}

function blocks(
  rows: Row[],
  pending: readonly PendingMessage[],
  localImages: (clientId: string) => LocalImage[] | undefined,
): Entry[] {
  const result: Entry[] = [];
  const recorded = new Set<string>();
  // Consecutive calls fold into one run; a task card always stands alone.
  const addCard = (card: ToolCard, key: string) => {
    const last = result.at(-1);
    if (!isTaskCard(card) && last?.kind === "tools" && !last.cards.some(isTaskCard)) {
      last.cards.push(card);
    } else {
      result.push({ kind: "tools", key, cards: [card] });
    }
  };
  for (const row of rows) {
    if (row.kind === "said") {
      result.push({ kind: "message", key: row.id, role: row.role, time: row.time, text: row.text, live: row.live });
      continue;
    }
    const card = toolCardFromItem(row.item, row.live);
    if (card) {
      addCard(card, row.id);
      continue;
    }
    if (row.item.type !== "userMessage") {
      continue;
    }
    if (row.item.clientId) {
      recorded.add(row.item.clientId);
    }
    const shown = storedShown(row.item, row.item.clientId ? localImages(row.item.clientId) : undefined);
    result.push({ kind: "message", key: row.id, role: "user", time: row.time, text: shown.text, live: false, shown });
  }
  for (const message of pending) {
    if (recorded.has(message.clientId)) {
      continue;
    }
    const shown = pendingShown(message);
    result.push({ kind: "message", key: message.clientId, role: "user", time: message.time, text: shown.text, live: false, shown, pending: message });
  }
  return result;
}

function openFile(file: ShownFile, pending: PendingMessage | undefined): void {
  if (file.path) {
    void showFilePreview({ name: file.name, mimeType: file.mimeType, path: file.path, fullTextPath: file.fullTextPath });
    return;
  }
  const local = pending?.attachments.find((attachment) => attachment.id === file.localId);
  const localSrc = local ? getAttachmentPreviewUrl(local) : null;
  if (localSrc) {
    void showFilePreview({ name: file.name, mimeType: file.mimeType, localSrc });
  }
}

@customElement("jt-chat")
export class JtChat extends LitElement implements ChatScrollHost {
  private readonly menuPaneId = crypto.randomUUID();
  @property({ attribute: false }) rows: Row[] = [];
  /// Messages shown at send, in the order sent, until their records replace them.
  @property({ attribute: false }) pending: readonly PendingMessage[] = [];
  /// The page's own pictures of a message sent here, so they do not flash as it is recorded.
  @property({ attribute: false }) localImages: (clientId: string) => LocalImage[] | undefined = () => undefined;
  @property({ attribute: false }) hasOlder = false;
  @property({ attribute: false }) loadingOlder = false;
  /// Whether voice is up here, so a message that was not sent can be sent again.
  @property({ attribute: false }) ready = false;
  /// The items whose call waits for the user's answer.
  @property({ attribute: false }) waitingItems: ReadonlySet<string> = new Set();
  /// The work JT handed off, by id, for the task cards.
  @property({ attribute: false }) delegations: ReadonlyMap<string, Delegation> = new Map();
  @state() private newMessagesBelow = false;
  /// Which tool rows and runs the reader opened, kept by their keys across updates.
  @state() private openTools: ReadonlySet<string> = new Set();

  renderLifecycle: RenderLifecycle = {
    invalidate: () => this.requestUpdate(),
    afterCommit: (run, cancel) => {
      let cancelled = false;
      void this.updateComplete.then(() => {
        if (!cancelled) {
          run();
        }
      });
      return () => {
        cancelled = true;
        cancel();
      };
    },
  };
  chatLastScrollTop = 0;
  chatLastScrollHeight = 0;
  chatHasAutoScrolled = false;
  chatUserNearBottom = true;
  chatFollowLocked = false;
  chatReadingHistory = false;
  private programmaticScroll = false;
  private pendingPosition: ChatSessionScrollPosition | undefined;

  get chatNewMessagesBelow(): boolean {
    return this.newMessagesBelow;
  }
  set chatNewMessagesBelow(value: boolean) {
    this.newMessagesBelow = value;
  }
  chatIsProgrammaticScroll = () => this.programmaticScroll;
  chatScrollElement = () => this.querySelector<HTMLElement>(".chat-thread");
  chatScrollToEnd = ({ behavior }: { behavior?: ScrollBehavior }) => {
    const element = this.chatScrollElement();
    if (!element) {
      return false;
    }
    this.programmaticScroll = true;
    element.scrollTo({ top: element.scrollHeight, behavior });
    window.setTimeout(() => {
      this.programmaticScroll = false;
    }, behavior === "smooth" ? 400 : 0);
    return true;
  };

  private lastRowCount = 0;
  private lastFirstRowId: string | undefined;
  private historyObserver: IntersectionObserver | null = null;

  createRenderRoot() {
    return this;
  }

  connectedCallback(): void {
    super.connectedCallback();
    resetChatScroll(this);
  }

  disconnectedCallback(): void {
    super.disconnectedCallback();
    this.clearHistoryObserver();
    removeReplyContextMenu(this.menuPaneId);
  }

  protected updated(changed: PropertyValues<this>): void {
    if (changed.has("rows") || changed.has("pending")) {
      if (this.pendingPosition) {
        const element = this.chatScrollElement();
        if (element) {
          element.scrollTop = this.pendingPosition.scrollTop;
          this.chatLastScrollTop = element.scrollTop;
          this.chatLastScrollHeight = element.scrollHeight;
          this.pendingPosition = undefined;
        }
      }
      const firstRowId = this.rows[0]?.id;
      const prepended = this.lastFirstRowId !== undefined && firstRowId !== this.lastFirstRowId && this.rows.length > this.lastRowCount;
      if (!prepended) {
        scheduleChatScroll(this, this.lastRowCount === 0, false, { contentChanged: true });
      }
      this.lastRowCount = this.rows.length;
      this.lastFirstRowId = firstRowId;
    }
    if (this.loadingOlder || !this.hasOlder) {
      this.clearHistoryObserver();
    }
  }

  capturePosition(): ChatSessionScrollPosition | undefined {
    return this.pendingPosition ?? (this.chatScrollElement()
      ? captureChatSessionScrollPosition(this.chatScrollElement()!) : undefined);
  }

  /// Restore a reader's offset; a new conversation or an end anchor follows the tail.
  showAnotherConversation(position?: ChatSessionScrollPosition): void {
    announceMenu();
    resetChatScroll(this);
    this.pendingPosition = position && !position.anchorToEnd ? position : undefined;
    if (this.pendingPosition) {
      this.chatHasAutoScrolled = true;
      this.chatUserNearBottom = false;
      this.chatFollowLocked = true;
      this.chatReadingHistory = true;
    }
    this.clearHistoryObserver();
    this.lastRowCount = 0;
    this.lastFirstRowId = undefined;
  }

  /// Keeps the reader's place when older history lands above.
  keepPlaceWhilePrepending(update: () => void): void {
    const element = this.chatScrollElement();
    const before = element ? element.scrollHeight - element.scrollTop : 0;
    update();
    void this.updateComplete.then(() => {
      const target = this.chatScrollElement();
      if (target) {
        this.programmaticScroll = true;
        target.scrollTop = target.scrollHeight - before;
        this.programmaticScroll = false;
      }
    });
  }

  private onScroll(event: Event): void {
    handleChatScroll(this, event);
  }

  // Older history loads on its own only after the reader moves upward near the
  // top; the observer then fires when the sentinel comes within the prefetch edge.
  private onHistoryIntent(event: WheelEvent): void {
    const root = event.currentTarget as HTMLElement;
    if (
      event.deltaY >= 0 ||
      root.scrollTop > HISTORY_PREFETCH_EDGE_PX ||
      this.loadingOlder ||
      !this.hasOlder ||
      this.historyObserver
    ) {
      return;
    }
    const sentinel = root.querySelector<HTMLElement>(".chat-history-sentinel");
    if (!sentinel) {
      return;
    }
    this.historyObserver = new IntersectionObserver(
      (entries, observer) => {
        if (this.historyObserver !== observer || !entries.some((entry) => entry.isIntersecting)) {
          return;
        }
        this.clearHistoryObserver();
        this.requestOlder();
      },
      { root, rootMargin: `${HISTORY_PREFETCH_EDGE_PX}px 0px 0px`, threshold: 0 },
    );
    this.historyObserver.observe(sentinel);
  }

  private clearHistoryObserver(): void {
    this.historyObserver?.disconnect();
    this.historyObserver = null;
  }

  private requestOlder(): void {
    if (this.hasOlder && !this.loadingOlder) {
      this.dispatchEvent(new CustomEvent("load-older", { bubbles: true }));
    }
  }

  /// A message just sent shows at once, and the chat goes down to it even when the reader had scrolled up.
  followSent(): void {
    scheduleChatScroll(this, true, true, { source: "manual" });
  }

  private jumpToLatest(): void {
    handleChatScrollTakeover(this, true);
    scheduleChatScroll(this, false, true, { source: "manual" });
  }

  private onClick(event: Event): void {
    handleMarkdownCodeBlockClick(event);
    handleMarkdownTableInteraction(event);
    // A picture in JT's words opens in the image viewer.
    const target = event.target;
    if (target instanceof HTMLImageElement && target.closest(".chat-group.assistant .chat-text")) {
      event.preventDefault();
      void showImageViewer([{ src: target.src, name: target.alt || "Image" }], 0);
    }
  }

  render() {
    const content = blocks(this.rows, this.pending, this.localImages);
    return html`
      <div class="chat">
        <div
          class="chat-thread chat-thread--direct"
          ${markdownBlocks()}
          role="log"
          aria-live="off"
          aria-relevant="additions"
          tabindex="0"
          @scroll=${this.onScroll}
          @wheel=${{ handleEvent: (event: WheelEvent) => this.onHistoryIntent(event), passive: true }}
          @click=${this.onClick}
          @contextmenu=${(event: MouseEvent) => handleTranscriptContextMenu(event, {
            paneId: this.menuPaneId,
            onFocusComposer: () => this.closest("jt-right-panel")?.querySelector<HTMLTextAreaElement>("textarea")?.focus({ preventScroll: true }),
          })}
        >
          <div class="chat-thread-inner">
            ${this.hasOlder ? html`<div class="chat-history-sentinel"></div>` : nothing}
            ${this.hasOlder
              ? renderChatHistoryBoundary({
                  hasMore: true,
                  loading: this.loadingOlder,
                  onShowEarlier: () => this.requestOlder(),
                })
              : nothing}
            ${content.length === 0
              ? html`<div class="chat-empty">Say something, or type below.</div>`
              : nothing}
            ${repeat(
              content,
              (entry) => entry.key,
              (entry) => (entry.kind === "tools" ? this.renderTools(entry) : this.renderGroup(entry)),
            )}
          </div>
        </div>
        <div class="chat-scroll-to-bottom-wrap">
          <button
            class="chat-scroll-to-bottom"
            data-visible=${this.newMessagesBelow}
            type="button"
            ?inert=${!this.newMessagesBelow}
            aria-hidden=${!this.newMessagesBelow}
            @click=${this.jumpToLatest}
            aria-label="Scroll to latest"
          >
            ${icons.arrowDown}
          </button>
        </div>
      </div>
    `;
  }

  private readonly toolOptions: ToolRenderOptions = {
    isWaiting: (card) => this.waitingItems.has(card.id),
    isExpanded: (key) => this.openTools.has(key),
    onToggle: (keys) => {
      const open = new Set(this.openTools);
      const wasOpen = keys.some((key) => open.has(key));
      for (const key of keys) {
        if (wasOpen) open.delete(key);
        else open.add(key);
      }
      this.openTools = open;
    },
    renderResults: renderToolResults,
  };

  /// One call as its row or task card, or a run of calls as one summary.
  private renderTools(run: ToolRun) {
    const [first] = run.cards;
    const content =
      run.cards.length === 1 && isTaskCard(first)
        ? renderTaskCard(first, this.delegationOf(first), this.toolOptions)
        : run.cards.length === 1
          ? renderToolCard(first, this.toolOptions)
          : renderActivityGroup(run.key, run.cards, this.toolOptions);
    return html`<div class="chat-group tool chat-group--turn-block chat-group--activity" data-chat-row-key=${run.key}>
      <div class="chat-group-messages">${content}</div>
    </div>`;
  }

  private delegationOf(card: ToolCard): Delegation | undefined {
    const id = delegationIdOf(card);
    return id ? this.delegations.get(id) : undefined;
  }

  /// A message whose voice session ended before it was recorded.
  private renderNotSent(message: PendingMessage) {
    return html`<span class="chat-send-status" data-send-state="failed">
      <span aria-hidden="true">·</span>
      <span>Not sent</span>
      <span aria-hidden="true">·</span>
      <button
        class="chat-send-status__action chat-send-status__retry"
        type="button"
        ?disabled=${!this.ready}
        @click=${() => this.dispatchEvent(new CustomEvent("retry-pending", { detail: message.clientId, bubbles: true }))}
      >
        Retry
      </button>
    </span>`;
  }

  private renderGroup(group: Group) {
    const { text, live, shown, pending } = group;
    const notSent = pending?.state === "notSent" ? pending : undefined;
    const images = shown?.images ?? [];
    const files = shown?.files ?? [];
    const withMedia = images.length > 0 || files.length > 0;
    const openSent = (file: ShownFile) => openFile(file, pending);
    const videoPreviews = renderMessageVideoPreviews(files, openSent);
    // A message's documents widen it to the column; pasted texts, audio and video do not.
    const hasUserFiles = files.some(
      (file) => !file.pastedText && !["audio", "video"].includes(resolveAttachmentFileIcon(file.name, file.mimeType ?? undefined).family),
    );
    const bubbleClasses = [
      "chat-bubble",
      withMedia ? "chat-bubble--with-images" : "",
      hasUserFiles ? "chat-bubble--with-files" : "",
      live ? "streaming" : "",
    ]
      .filter(Boolean)
      .join(" ");
    return html`
      <div class="chat-group ${group.role} chat-group--with-footer" data-chat-row-key=${group.key}>
        <span class="hud-tile chat-group__tile" aria-hidden="true">${group.role === "assistant" ? icons.jt : icons.person}</span>
        <div class="chat-group-messages">
          <div class=${bubbleClasses} data-message-id=${group.key} data-message-text=${text || nothing} .messageActions=${{ copyMarkdown: text }}>
            ${renderMessageImages(images, (index) => void showImageViewer(images, index), videoPreviews)}
            ${renderMessageFiles(files, openSent)}
            ${text || !withMedia
              ? renderMessageMarkdown(
                  text,
                  group.key,
                  { role: group.role, isStreaming: live },
                  {
                    codeBlockChrome: group.role === "user" ? "none" : "copy",
                    codeBlockInteraction: group.role === "assistant" ? "interactive" : "static",
                    tableInteractions: "enabled",
                  },
                )
              : nothing}
          </div>
          ${group.role === "assistant" && !live ? renderLinkCards(linksIn(text)) : nothing}
          ${group.role === "assistant" && !live ? renderFileCards(filesIn(text)) : nothing}
        </div>
        ${live
          ? nothing
          : html`<div class="chat-group-footer${notSent ? " chat-group-footer--send-status" : ""}">
              <div class="chat-group-footer__meta">
                ${notSent ? this.renderNotSent(notSent) : nothing}
                ${group.time !== null ? renderChatTimestamp(group.time) : nothing}
              </div>
              ${text
                ? html`<div class="chat-group-footer-actions" data-message-actions-for=${group.key}>
                    ${renderCopyButton(text, "Copy", true)}
                  </div>`
                : nothing}
            </div>`}
      </div>
    `;
  }
}
