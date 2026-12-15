// The composer's attachments: the picker, pasted files and long pastes, dropped files, their reads,
// and the row of thumbnails and cards above the text field.
import { html, nothing } from "lit";
import { repeat } from "lit/directives/repeat.js";
import { styleMap } from "lit/directives/style-map.js";
import { icons } from "../lib/icons.ts";
import { scrollState } from "../lib/scroll-state.ts";
import { admitAttachmentFiles } from "./attachment-admission.ts";
import { renderCompactAttachmentFile } from "./attachment-file.ts";
import {
  encodeTextAsDataUrl,
  generateAttachmentId,
  getAttachmentPreviewUrl,
  registerAttachmentPayload,
  releaseAttachmentPayload,
} from "./attachment-payload-store.ts";
import type { AttachmentRead, AttachmentReadLifecycle } from "./attachment-reads.ts";
import { isImageAttachment, type AttachmentLimits, type ComposerAttachment } from "./attachment-types.ts";
import { canShowInTextField, nextPastedTextName } from "./pasted-text.ts";

/** A paste longer than this becomes a text file of its own. */
export const LARGE_PASTE_TEXT_THRESHOLD = 1000;

export type AttachmentControlsProps = {
  attachmentLimits?: AttachmentLimits;
  attachmentReads: AttachmentReadLifecycle;
  getAttachments: () => ComposerAttachment[];
  onAttachmentsChange: (next: ComposerAttachment[]) => void;
  onOpenImage?: (attachment: ComposerAttachment) => void;
  onOpenPastedText?: (attachment: ComposerAttachment) => void;
  onShowPastedText?: (attachment: ComposerAttachment) => void;
  /** The pasted text an item holds, for its look; null while unknown. */
  pastedText?: (attachment: ComposerAttachment) => string | null;
};

export function isFileDrag(dataTransfer: DataTransfer | null): boolean {
  return Array.from(dataTransfer?.types ?? []).includes("Files");
}

function attachmentFromFile(
  file: File,
  dataUrl: string,
  origin: ComposerAttachment["origin"] = "file",
): ComposerAttachment {
  const attachment = {
    id: generateAttachmentId(),
    origin,
    mimeType: file.type || "application/octet-stream",
    fileName: file.name,
    sizeBytes: file.size,
  };
  return registerAttachmentPayload({ attachment, dataUrl, file });
}

/** What is attached, including files still being read. */
function attachedAndReading(props: AttachmentControlsProps): ComposerAttachment[] {
  return props.attachmentReads.project(props.getAttachments()).map(({ attachment }) => attachment);
}

function handleLargeTextPaste(e: ClipboardEvent, props: AttachmentControlsProps): boolean {
  const text = e.clipboardData?.getData("text/plain");
  if (!text || text.length <= LARGE_PASTE_TEXT_THRESHOLD) {
    return false;
  }
  e.preventDefault();
  addPastedText(text, props);
  return true;
}

/** A text of its own in the composer, as a long paste becomes. */
export function addPastedText(text: string, props: AttachmentControlsProps): ComposerAttachment | null {
  const attached = attachedAndReading(props);
  const name = nextPastedTextName(new Set(attached.map((attachment) => attachment.fileName)));
  const file = new File([text], name, { type: "text/plain" });
  if (admitAttachmentFiles([file], props.attachmentLimits, attached).length === 0) {
    // The refusal named the file; the clipboard still holds the text.
    return null;
  }
  const attachment = attachmentFromFile(file, encodeTextAsDataUrl(text), "paste");
  props.onAttachmentsChange([...props.getAttachments(), attachment]);
  return attachment;
}

function dataImageClipboardFile(
  dataUrl: string,
  baseName = "pasted-image",
): { file: File; dataUrl: string } | null {
  const trimmed = dataUrl.trim();
  const commaIndex = trimmed.indexOf(",");
  const match =
    commaIndex >= 0 ? /^data:(image\/[a-z0-9.+-]+);base64$/i.exec(trimmed.slice(0, commaIndex)) : null;
  if (!match) {
    return null;
  }
  const mimeType = match[1]?.toLowerCase();
  const base64Source = trimmed.slice(commaIndex + 1);
  if (!mimeType || !base64Source) {
    return null;
  }
  const base64 = base64Source.replace(/\s+/g, "");
  try {
    const binary = atob(base64);
    const bytes = new Uint8Array(binary.length);
    for (let i = 0; i < binary.length; i++) {
      bytes[i] = binary.charCodeAt(i);
    }
    const extension = mimeType.split("/")[1]?.replace(/[^a-z0-9.+-]/gi, "") || "png";
    return {
      file: new File([bytes], `${baseName}.${extension}`, { type: mimeType }),
      dataUrl: `data:${mimeType};base64,${base64}`,
    };
  } catch {
    return null;
  }
}

function readAttachmentFile(
  file: File,
  entry: AttachmentRead,
  reads: AttachmentReadLifecycle,
  props: AttachmentControlsProps,
): void {
  const signal = reads.readSignal;
  if (signal.aborted) {
    reads.remove(entry);
    return;
  }
  const reader = new FileReader();
  let settled = false;
  const finish = (outcome: "ready" | "error" | "aborted") => {
    if (settled) {
      return;
    }
    settled = true;
    signal.removeEventListener("abort", abort);
    entry.cancel = undefined;
    if (outcome === "ready" && typeof reader.result === "string" && !signal.aborted) {
      const completed = registerAttachmentPayload({
        attachment: entry.attachment,
        dataUrl: reader.result,
        file,
      });
      const ready = [...props.getAttachments(), completed];
      const readyIds = new Set(ready.map(({ id }) => id));
      // Publish only readable payloads, in admission order, before releasing send.
      props.onAttachmentsChange(
        reads
          .project(ready)
          .filter(({ attachment }) => readyIds.has(attachment.id))
          .map(({ attachment }) => attachment),
      );
      reads.complete(entry);
    } else if (outcome === "aborted" || signal.aborted) {
      reads.remove(entry);
    } else {
      reads.fail(entry);
    }
    reads.updatePending(signal, -1);
  };
  const abort = () => {
    finish("aborted");
    reader.abort();
  };
  entry.cancel = abort;
  signal.addEventListener("abort", abort, { once: true });
  reader.addEventListener("error", () => finish("error"), { once: true });
  reader.addEventListener("abort", () => finish("aborted"), { once: true });
  reader.addEventListener("load", () => finish("ready"), { once: true });
  reader.addEventListener("progress", (event) => {
    if (!settled && event.lengthComputable && event.total > 0) {
      reads.updateProgress(entry, Math.min(1, Math.max(0, event.loaded / event.total)));
    }
  });
  reads.updatePending(signal, 1);
  try {
    reader.readAsDataURL(file);
  } catch {
    finish("error");
  }
}

/** Admits files and reads them into the draft. */
export function appendAttachmentFiles(candidates: readonly File[], props: AttachmentControlsProps): void {
  const reads = props.attachmentReads;
  if (candidates.length === 0 || reads.readSignal.aborted) {
    return;
  }
  const files = admitAttachmentFiles(candidates, props.attachmentLimits, attachedAndReading(props));
  if (files.length === 0) {
    return;
  }
  const entries = reads.begin(files, props.getAttachments());
  entries.forEach((entry, index) => {
    const file = files[index];
    if (file) {
      readAttachmentFile(file, entry, reads, props);
    }
  });
}

/**
 * Every file on the clipboard becomes an attachment: files copied in Finder, images, screenshots.
 * Text stays text unless it is long.
 */
export function handleAttachmentPaste(e: ClipboardEvent, props: AttachmentControlsProps): void {
  const data = e.clipboardData;
  if (!data) {
    return;
  }
  const files = Array.from(data.files ?? []);
  const imageFiles =
    files.length > 0
      ? files
      : Array.from(data.items ?? [])
          .filter((item) => item.kind === "file")
          .map((item) => item.getAsFile())
          .filter((file): file is File => file !== null);
  if (imageFiles.length > 0) {
    e.preventDefault();
    appendAttachmentFiles(imageFiles, props);
    return;
  }
  const text = data.getData("text/plain");
  const pasted = text ? dataImageClipboardFile(text) : null;
  if (!pasted) {
    handleLargeTextPaste(e, props);
    return;
  }
  e.preventDefault();
  if (admitAttachmentFiles([pasted.file], props.attachmentLimits, attachedAndReading(props)).length === 0) {
    return;
  }
  props.onAttachmentsChange([...props.getAttachments(), attachmentFromFile(pasted.file, pasted.dataUrl)]);
}

/** The picker: any type, several at once. */
export function renderAttachmentInput(props: AttachmentControlsProps) {
  return html`<input
    type="file"
    multiple
    class="agent-chat__file-input"
    tabindex="-1"
    aria-hidden="true"
    @change=${(event: Event) => {
      const input = event.target;
      if (!(input instanceof HTMLInputElement)) {
        return;
      }
      const files = [...(input.files ?? [])];
      input.value = "";
      appendAttachmentFiles(files, props);
    }}
  />`;
}

export function renderAttachmentTrigger(onClick: () => void) {
  return html`
    <button
      type="button"
      class="hud-tile agent-chat__input-btn--attach"
      aria-label="Add attachment"
      title="Add attachment"
      @click=${onClick}
    >
      ${icons.plus}
    </button>
  `;
}

// Keep the live region mounted so changes in the number of files are announced.
export function renderAttachmentReadStatus(pendingReads: number) {
  return html`<div class="chat-attachments-status sr-only" role="status" aria-live="polite" aria-atomic="true">
    ${pendingReads > 0 ? `Preparing ${pendingReads} ${pendingReads === 1 ? "attachment" : "attachments"}…` : nothing}
  </div>`;
}

function removeAttachment(entry: AttachmentRead, props: AttachmentControlsProps): void {
  props.attachmentReads.remove(entry);
  const next = props.getAttachments().filter((attachment) => attachment.id !== entry.attachment.id);
  releaseAttachmentPayload(entry.attachment.id);
  props.onAttachmentsChange(next);
}

function renderPastedText(attachment: ComposerAttachment, props: AttachmentControlsProps) {
  const text = props.pastedText?.(attachment) ?? null;
  const showable = text !== null && canShowInTextField(text);
  return renderCompactAttachmentFile(attachment, {
    onOpen: props.onOpenPastedText ? () => props.onOpenPastedText?.(attachment) : undefined,
    openLabel: `Edit ${attachment.fileName}`,
    subtitleAction:
      showable && props.onShowPastedText
        ? { label: "Show in text field", onClick: () => props.onShowPastedText?.(attachment) }
        : undefined,
  });
}

function renderAttachmentImage(attachment: ComposerAttachment, props: AttachmentControlsProps) {
  const src = getAttachmentPreviewUrl(attachment);
  if (!src) {
    return nothing;
  }
  const title = attachment.fileName.trim() || "Image";
  if (!props.onOpenImage) {
    return html`<img src=${src} alt=${title} />`;
  }
  return html`
    <button
      type="button"
      class="chat-message-image-button chat-attachment-image-button"
      aria-label=${`Open ${title}`}
      @click=${() => props.onOpenImage?.(attachment)}
    >
      <img src=${src} alt=${title} />
    </button>
  `;
}

export function renderAttachmentRow(props: AttachmentControlsProps) {
  const entries = props.attachmentReads.project(props.getAttachments());
  if (entries.length === 0) {
    return nothing;
  }
  return html`
    <div class="chat-attachments-preview" ${scrollState(true)}>
      ${repeat(
        entries,
        ({ attachment }) => attachment.id,
        (entry) => {
          const att = entry.attachment;
          const reading = entry.state === "reading";
          const failed = entry.state === "error";
          const failureLabel = `Could not attach: ${att.fileName}`;
          const removeLabel = att.fileName.trim() ? `Remove ${att.fileName}` : "Remove attachment";
          const image = isImageAttachment(att);
          return html`
            <div
              class=${[
                "chat-attachment-thumb",
                image && !failed ? "" : "chat-attachment-thumb--file",
                failed ? "chat-attachment-thumb--error" : "",
              ]
                .filter(Boolean)
                .join(" ")}
              aria-busy=${reading ? "true" : "false"}
            >
              ${failed
                ? html`<span class="chat-attachment-error" tabindex="0" role="img" aria-label=${failureLabel} title=${failureLabel}>
                    ${renderCompactAttachmentFile(att, { subtitle: "Could not attach" })}
                  </span>`
                : reading
                  ? nothing
                  : att.origin === "paste"
                    ? renderPastedText(att, props)
                    : image && getAttachmentPreviewUrl(att)
                      ? renderAttachmentImage(att, props)
                      : renderCompactAttachmentFile(att)}
              <span
                class="chat-attachment-loading"
                data-state=${entry.state}
                data-indeterminate=${reading && entry.progress === undefined ? "true" : "false"}
                aria-hidden="true"
                ><span style=${styleMap({ transform: entry.progress === undefined ? undefined : `scaleX(${entry.progress})` })}></span
              ></span>
              <button
                class="chat-attachment-remove"
                type="button"
                aria-label=${removeLabel}
                title=${removeLabel}
                @click=${() => removeAttachment(entry, props)}
              >
                ${icons.x}
              </button>
            </div>
          `;
        },
      )}
    </div>
  `;
}
