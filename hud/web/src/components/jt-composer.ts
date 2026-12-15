import { html, LitElement, nothing, type TemplateResult } from "lit";
import { customElement, property, state } from "lit/decorators.js";
import { ref } from "lit/directives/ref.js";
import {
  getAttachmentDataUrl,
  getAttachmentPreviewUrl,
  readTextFromDataUrl,
  registerAttachmentPayload,
  encodeTextAsDataUrl,
  releaseAttachmentPayload,
} from "../attachments/attachment-payload-store.ts";
import { AttachmentReadLifecycle } from "../attachments/attachment-reads.ts";
import { isImageAttachment, type AttachmentLimits, type ComposerAttachment } from "../attachments/attachment-types.ts";
import {
  addPastedText,
  appendAttachmentFiles,
  handleAttachmentPaste,
  LARGE_PASTE_TEXT_THRESHOLD,
  renderAttachmentInput,
  renderAttachmentReadStatus,
  renderAttachmentRow,
  renderAttachmentTrigger,
  type AttachmentControlsProps,
} from "../attachments/composer-attachments.ts";
import { showImageViewer } from "../attachments/image-viewer.ts";
import { showPastedTextEditor } from "../attachments/pasted-text-dialog.ts";
import { appendPastedTextToDraft } from "../attachments/pasted-text.ts";
import {
  adjustTextareaHeight,
  disconnectTextareaOverflowObserver,
  observeTextareaOverflow,
  scheduleTextareaHeightAdjustment,
} from "../chat/chat-composer-dom.ts";
import { icons } from "../lib/icons.ts";
import {
  defaultLabel,
  MODE_DESCRIPTIONS,
  MODE_LABELS,
  PERMISSION_MODES,
  PERMISSIONS_HELP,
  PERMISSIONS_LABEL,
  type PermissionMode,
} from "../conversations/permission-modes.ts";
import type { MenuItem } from "./jt-menu.ts";
import "./jt-menu.ts";

/// The composer's permission picker chose a mode for its conversation; `default` is the
/// configured one.
export const PERMISSION_SELECT = "permission-select";
export type PermissionSelection = { threadId: string; mode: PermissionMode | "default" };

/// The conversation's permission mode as the picker shows it.
export type PermissionState = {
  /// Unknown until the backend reports the conversation's settings.
  mode: PermissionMode | undefined;
  defaultMode: PermissionMode | undefined;
  /// A change is being applied; another waits for it.
  pending: boolean;
};

const PERMISSION_ICONS: Record<PermissionMode, TemplateResult> = {
  "read-only": icons.shieldEllipsis,
  guarded: icons.shieldLock,
  workspace: icons.shieldCog,
  full: icons.shieldAlert,
};

// Each edit creates a new snapshot, even if the user types the same text again.
export type ComposerSubmission = {
  threadId: string;
  text: string;
  attachments: readonly ComposerAttachment[];
};
type FailedSubmission = {
  submission: ComposerSubmission;
  message: string;
  /** Back in the composer, which alone holds it now: only the error shows, until the next send. */
  restored: boolean;
};

function emptyDraft(threadId: string): ComposerSubmission {
  return { threadId, text: "", attachments: [] };
}

/** The text a pasted-text item holds. */
function pastedTextOf(attachment: ComposerAttachment): string | null {
  const dataUrl = getAttachmentDataUrl(attachment);
  return dataUrl ? readTextFromDataUrl(dataUrl) : null;
}

@customElement("jt-composer")
export class JtComposer extends LitElement {
  /// False while the voice session is not up; typing and attaching go on, sending waits.
  @property({ attribute: false }) ready = false;
  /// What one message may carry, once the backend has said.
  @property({ attribute: false }) attachmentLimits?: AttachmentLimits;
  @property({ attribute: false }) permission: PermissionState | null = null;
  @state() private permissionMenu: { x: number; y: number } | null = null;
  @state() private draft: ComposerSubmission = emptyDraft("");
  private drafts = new Map<string, ComposerSubmission>();
  /// Each conversation's files still being read, so a read finishes in its own draft.
  private reads = new Map<string, AttachmentReadLifecycle>();
  private pending = new Set<ComposerSubmission>();
  private failed: FailedSubmission[] = [];
  private textarea: HTMLTextAreaElement | null = null;

  createRenderRoot() {
    return this;
  }

  disconnectedCallback(): void {
    super.disconnectedCallback();
    if (this.textarea) {
      disconnectTextareaOverflowObserver(this.textarea);
    }
  }

  focusField(): void {
    this.textarea?.focus();
  }

  get field(): HTMLTextAreaElement | null {
    return this.textarea;
  }

  showThread(threadId: string): void {
    if (threadId === this.draft.threadId) return;
    this.drafts.set(this.draft.threadId, this.draft);
    this.draft = this.drafts.get(threadId) ?? emptyDraft(threadId);
    this.syncTextarea();
  }

  /// Files dropped on the chat join the conversation shown.
  addFiles(files: File[]): void {
    appendAttachmentFiles(files, this.controls(this.draft.threadId));
  }

  /// Text released at the bar joins the draft as a paste does: at the field's caret, or as a text of
  /// its own when it is long.
  pasteText(text: string): void {
    if (text.length > LARGE_PASTE_TEXT_THRESHOLD) {
      addPastedText(text, this.controls(this.draft.threadId));
      return;
    }
    const field = this.textarea;
    if (!field) {
      return;
    }
    field.focus({ preventScroll: true });
    field.setRangeText(text, field.selectionStart, field.selectionEnd, "end");
    field.dispatchEvent(new Event("input", { bubbles: true }));
  }

  /// The backend took it: its pending mark and any failure line go. The composer let go of it at send.
  accept(submission: ComposerSubmission): void {
    this.pending.delete(submission);
    this.failed = this.failed.filter((entry) => entry.submission !== submission);
    this.requestUpdate();
  }

  /// The backend refused it. It goes back into the composer only if its conversation is shown and the
  /// composer there is blank, and the failure line then only states the error; otherwise the newer
  /// draft stays and the failure line holds the refused message, with Retry.
  fail(submission: ComposerSubmission, message: string): void {
    this.pending.delete(submission);
    const current = this.draftFor(submission.threadId);
    const restored =
      submission.threadId === this.draft.threadId && !current.text.trim() && current.attachments.length === 0;
    if (restored) {
      this.setDraft(submission);
      this.syncTextarea();
    }
    const entry = { submission, message, restored };
    const index = this.failed.findIndex((item) => item.submission === submission);
    if (index < 0) {
      this.failed = [...this.failed, entry];
    } else {
      this.failed = this.failed.map((item, i) => i === index ? entry : item);
    }
    this.requestUpdate();
  }

  private draftFor(threadId: string): ComposerSubmission {
    return threadId === this.draft.threadId ? this.draft : this.drafts.get(threadId) ?? emptyDraft(threadId);
  }

  private setDraft(next: ComposerSubmission): void {
    if (next.threadId === this.draft.threadId) {
      this.draft = next;
    }
    this.drafts.set(next.threadId, next);
  }

  private readsFor(threadId: string): AttachmentReadLifecycle {
    let reads = this.reads.get(threadId);
    if (!reads) {
      reads = new AttachmentReadLifecycle(() => this.requestUpdate());
      this.reads.set(threadId, reads);
    }
    return reads;
  }

  private controls(threadId: string): AttachmentControlsProps {
    return {
      attachmentLimits: this.attachmentLimits,
      attachmentReads: this.readsFor(threadId),
      getAttachments: () => [...this.draftFor(threadId).attachments],
      onAttachmentsChange: (attachments) => this.setDraft({ ...this.draftFor(threadId), attachments }),
      onOpenImage: (attachment) => this.openImage(threadId, attachment),
      onOpenPastedText: (attachment) => void this.editPastedText(threadId, attachment),
      onShowPastedText: (attachment) => {
        const text = pastedTextOf(attachment);
        if (text !== null) {
          this.moveIntoField(threadId, attachment, text, Promise.resolve());
        }
      },
      pastedText: pastedTextOf,
    };
  }

  private openImage(threadId: string, attachment: ComposerAttachment): void {
    const images = this.draftFor(threadId).attachments.filter((candidate) => candidate.origin !== "paste" && isImageAttachment(candidate));
    const shown = images.flatMap((image) => {
      const src = getAttachmentPreviewUrl(image);
      return src ? [{ src, name: image.fileName }] : [];
    });
    const index = images.findIndex((image) => image.id === attachment.id);
    if (index >= 0) {
      void showImageViewer(shown, index);
    }
  }

  private async editPastedText(threadId: string, attachment: ComposerAttachment): Promise<void> {
    const text = pastedTextOf(attachment);
    if (text === null) {
      return;
    }
    const edit = await showPastedTextEditor({ name: attachment.fileName, text });
    // The item may have been sent or removed meanwhile.
    if (!edit || !this.draftFor(threadId).attachments.some((candidate) => candidate.id === attachment.id)) {
      return;
    }
    if (edit.action === "show") {
      this.moveIntoField(threadId, attachment, edit.text, edit.closed);
      return;
    }
    const file = new File([edit.text], attachment.fileName, { type: "text/plain" });
    const edited = registerAttachmentPayload({
      attachment: { ...attachment, sizeBytes: file.size },
      dataUrl: encodeTextAsDataUrl(edit.text),
      file,
    });
    const draft = this.draftFor(threadId);
    this.setDraft({
      ...draft,
      attachments: draft.attachments.map((candidate) => (candidate.id === attachment.id ? edited : candidate)),
    });
  }

  /// The text goes at the end of the field, and the field takes the keyboard once nothing covers it.
  private moveIntoField(threadId: string, attachment: ComposerAttachment, text: string, closed: Promise<void>): void {
    const draft = this.draftFor(threadId);
    releaseAttachmentPayload(attachment.id);
    this.setDraft({
      threadId,
      text: appendPastedTextToDraft(draft.text, text),
      attachments: draft.attachments.filter((candidate) => candidate.id !== attachment.id),
    });
    if (threadId !== this.draft.threadId) {
      return;
    }
    this.syncTextarea();
    void closed.then(() => {
      const field = this.textarea;
      if (field && this.draft.threadId === threadId) {
        field.focus({ preventScroll: true });
        field.setSelectionRange(field.value.length, field.value.length);
      }
    });
  }

  private syncTextarea(): void {
    if (this.textarea) {
      this.textarea.value = this.draft.text;
      adjustTextareaHeight(this.textarea);
    }
  }

  private get canSend(): boolean {
    const reading = this.readsFor(this.draft.threadId).pendingReads > 0;
    return (
      this.ready &&
      !reading &&
      !this.pending.has(this.draft) &&
      (this.draft.text.trim().length > 0 || this.draft.attachments.length > 0)
    );
  }

  private send(): void {
    if (!this.canSend) {
      return;
    }
    this.sendSubmission(this.draft);
  }

  private sendSubmission(submission: ComposerSubmission): void {
    if (this.pending.has(submission)) return;
    this.pending.add(submission);
    this.failed = this.failed.filter((entry) => !(entry.restored && entry.submission.threadId === submission.threadId));
    this.clearSubmitted(submission);
    this.requestUpdate();
    this.dispatchEvent(new CustomEvent("send", { detail: submission, bubbles: true }));
  }

  /// At send, the composer lets go of what it sent if it still holds exactly that; the message shown at
  /// once carries it from here.
  private clearSubmitted(submission: ComposerSubmission): void {
    if (this.draftFor(submission.threadId) !== submission) {
      return;
    }
    this.setDraft(emptyDraft(submission.threadId));
    this.drafts.delete(submission.threadId);
    if (this.draft.threadId === submission.threadId) {
      this.syncTextarea();
    }
  }

  private retry(submission: ComposerSubmission): void {
    if (this.ready) this.sendSubmission(submission);
  }

  /// Drops the refused message and its files' data, except files the composer holds. While a retry is
  /// on its way, the message shown at once still needs them; a message back in the composer keeps them.
  private dismiss(failure: FailedSubmission): void {
    const { submission } = failure;
    this.failed = this.failed.filter((entry) => entry !== failure);
    if (!failure.restored && !this.pending.has(submission)) {
      const held = new Set(this.draftFor(submission.threadId).attachments.map((attachment) => attachment.id));
      for (const attachment of submission.attachments) {
        if (!held.has(attachment.id)) {
          releaseAttachmentPayload(attachment.id);
        }
      }
    }
    this.requestUpdate();
  }

  // The Enter rule: nothing while an input method composes;
  // Enter sends, Shift+Enter breaks the line.
  private onKeyDown(event: KeyboardEvent): void {
    if (event.isComposing || event.keyCode === 229) {
      return;
    }
    if (event.key === "Enter" && !event.shiftKey) {
      event.preventDefault();
      this.send();
    }
  }

  private onInput(event: Event): void {
    const target = event.target as HTMLTextAreaElement;
    this.setDraft({ ...this.draft, text: target.value });
    adjustTextareaHeight(target);
  }

  private bindTextarea = (element: Element | undefined) => {
    if (this.textarea && this.textarea !== element) {
      disconnectTextareaOverflowObserver(this.textarea);
    }
    this.textarea = element instanceof HTMLTextAreaElement ? element : null;
    if (this.textarea) {
      observeTextareaOverflow(this.textarea);
      scheduleTextareaHeightAdjustment(this.textarea);
    }
  };

  /// The conversation's execution permissions.
  private renderPermissionPicker(threadId: string) {
    const permission = this.permission;
    if (!permission || !threadId) return nothing;
    const mode = permission.mode;
    const label = mode ? MODE_LABELS[mode] : defaultLabel(permission.defaultMode);
    const disabled = permission.pending || mode === undefined;
    const open = (event: MouseEvent) => {
      const rect = (event.currentTarget as HTMLElement).getBoundingClientRect();
      this.permissionMenu = { x: rect.left, y: rect.top };
    };
    const items: MenuItem[] = [
      { kind: "title", label: PERMISSIONS_LABEL },
      {
        kind: "item",
        id: "default",
        label: defaultLabel(permission.defaultMode),
        description: "The mode new conversations start in.",
        icon: icons.shieldCheck,
      },
      ...PERMISSION_MODES.map((option): MenuItem => ({
        kind: "item",
        id: option,
        label: MODE_LABELS[option],
        description: MODE_DESCRIPTIONS[option],
        icon: PERMISSION_ICONS[option],
        checked: option === mode,
      })),
    ];
    return html`
      <button
        type="button"
        class="chat-controls__inline-select-trigger chat-controls__permission-trigger ${disabled
          ? "chat-controls__inline-select-trigger--disabled"
          : ""} ${mode === "full" ? "chat-controls__permission-trigger--full" : ""}"
        aria-label=${`${PERMISSIONS_LABEL}: ${label}`}
        aria-haspopup="menu"
        title=${PERMISSIONS_HELP}
        ?disabled=${disabled}
        @click=${open}
      >
        <span class="chat-controls__permission-icon" aria-hidden="true">${mode
          ? PERMISSION_ICONS[mode]
          : icons.shieldCheck}</span>
        <span class="chat-controls__inline-select-label ${mode === "full"
          ? "chat-controls__permission-label--full"
          : ""}">${label}</span>
      </button>
      ${this.permissionMenu
        ? html`<jt-menu
            .items=${items}
            .anchor=${this.permissionMenu}
            .placement=${"top-start"}
            .label=${PERMISSIONS_LABEL}
            .onSelect=${(id: string) => {
              const selection: PermissionSelection = {
                threadId,
                mode: id === "default" ? "default" : (id as PermissionMode),
              };
              this.dispatchEvent(new CustomEvent(PERMISSION_SELECT, { detail: selection, bubbles: true }));
            }}
            .onClose=${() => {
              this.permissionMenu = null;
            }}
          ></jt-menu>`
        : nothing}
    `;
  }

  render() {
    const threadId = this.draft.threadId;
    const controls = this.controls(threadId);
    const failure = this.failed.find((entry) => entry.submission.threadId === threadId);
    const failedFiles = failure?.submission.attachments.length ?? 0;
    return html`
      ${failure
        ? html`<div class="composer-failure" role="alert">
            <span>Send failed: ${failure.message}</span>
            ${failure.restored
              ? nothing
              : html`<span class="composer-failure__text">${failure.submission.text ||
                    `${failedFiles} ${failedFiles === 1 ? "attachment" : "attachments"}`}</span>
                  <button type="button" class="btn btn--xs composer-retry" ?disabled=${!this.ready || this.pending.has(failure.submission)}
                    @click=${() => this.retry(failure.submission)}>Retry</button>`}
            <button type="button" class="btn btn--xs composer-retry" @click=${() => this.dismiss(failure)}>Dismiss</button>
          </div>`
        : nothing}
      <form
        class="agent-chat__input"
        @submit=${(event: SubmitEvent) => {
          event.preventDefault();
          this.send();
        }}
      >
        ${renderAttachmentRow(controls)}
        ${renderAttachmentReadStatus(this.readsFor(threadId).pendingReads)}
        ${renderAttachmentInput(controls)}
        <div class="agent-chat__composer-input-row">
          ${renderAttachmentTrigger(() => this.querySelector<HTMLInputElement>(".agent-chat__file-input")?.click())}
          <label class="agent-chat__composer-combobox">
            <textarea
              rows="1"
              autocomplete="off"
              aria-label="Ask JT"
              aria-keyshortcuts="Enter"
              placeholder="Ask JT"
              .value=${this.draft.text}
              @keydown=${this.onKeyDown}
              @input=${this.onInput}
              @paste=${(event: ClipboardEvent) => handleAttachmentPaste(event, this.controls(threadId))}
              ${ref(this.bindTextarea)}
            ></textarea>
          </label>
          <button class="hud-tile chat-send-btn" type="submit" aria-label="Send" title="Send" ?disabled=${!this.canSend}>
            ${icons.send}
          </button>
        </div>
        <div class="agent-chat__composer-footer">${this.renderPermissionPicker(threadId)}</div>
      </form>
    `;
  }
}
