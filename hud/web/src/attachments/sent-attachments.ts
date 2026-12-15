// A sent message's attachments in the chat: its pictures and videos, alone or in a grid, and its
// other files as cards, all above the typed text.
import { html, nothing, type TemplateResult } from "lit";
import { repeat } from "lit/directives/repeat.js";
import { renderCompactAttachmentFile } from "./attachment-file.ts";
import { renderCompactAttachmentCard } from "./attachment-card.ts";
import { getAttachmentPreviewUrl } from "./attachment-payload-store.ts";
import type { ComposerAttachment } from "./attachment-types.ts";
import { renderMessageVideoPreview } from "./message-video-preview.ts";
import { storedFileUrl } from "./stored-attachments.ts";
import { resolveAttachmentFileIcon } from "./attachment-file-icon.ts";

export type ShownImage = {
  src: string;
  name: string;
  /** The stored copy; absent while the message waits for its record. */
  path?: string;
};

export type ShownFile = {
  name: string;
  mimeType: string | null;
  path?: string;
  fullTextPath?: string | null;
  failure?: string | null;
  pastedText: boolean;
  /** The composer's copy while the message waits for its record. */
  localId?: string;
};

export type AttachmentTarget =
  | { kind: "image"; images: readonly ShownImage[]; index: number; inViewer?: boolean }
  | { kind: "file"; file: ShownFile };

/** Lets a right-click find what an element shows. */
export type AttachmentElement = HTMLElement & { attachmentTarget?: AttachmentTarget };

const MIN_CHAT_IMAGE_PREVIEW_WIDTH = 160;

/**
 * Once a picture's size is known its frame keeps the picture's shape, at most 400 × 360 and at
 * least 160 wide; a gallery's squares override the size.
 */
function sizeImageFrame(event: Event): void {
  const image = event.currentTarget;
  const frame = image instanceof HTMLImageElement ? image.closest(".chat-image-frame") : null;
  if (!(image instanceof HTMLImageElement) || !(frame instanceof HTMLElement)) {
    return;
  }
  const { naturalWidth, naturalHeight } = image;
  if (!(naturalWidth > 0) || !(naturalHeight > 0)) {
    return;
  }
  const ratio = naturalWidth / naturalHeight;
  const width =
    naturalWidth < MIN_CHAT_IMAGE_PREVIEW_WIDTH ? MIN_CHAT_IMAGE_PREVIEW_WIDTH : Math.min(naturalWidth, 400, 360 * ratio);
  const height = Math.min(360, width / ratio);
  frame.style.setProperty("--chat-image-width", `${width}px`);
  frame.style.setProperty("--chat-image-min-width", `${MIN_CHAT_IMAGE_PREVIEW_WIDTH}px`);
  frame.style.setProperty("--chat-image-ratio", `${width} / ${height}`);
  frame.classList.add("chat-image-frame--image");
}

export function renderMessageImages(
  images: readonly ShownImage[],
  onOpen?: (index: number) => void,
  previews: readonly TemplateResult[] = [],
) {
  const count = images.length + previews.length;
  if (count === 0) {
    return nothing;
  }
  const layout = [
    "chat-message-images",
    count === 1 ? "chat-message-images--single" : "chat-message-images--gallery",
    count === 2 || count === 4 ? "chat-message-images--two-column" : "",
    count === 5 ? "chat-message-images--five" : "",
  ]
    .filter(Boolean)
    .join(" ");
  return html`<div class=${layout}>
    ${repeat(
      images,
      (image) => image.path ?? image.src,
      (image, index) => html`<span
        class="chat-image-frame"
        data-attachment
        .attachmentTarget=${{ kind: "image", images, index } satisfies AttachmentTarget}
      >
        <button
          type="button"
          class="chat-message-image-button"
          aria-label=${`Open ${image.name}`}
          @click=${(event: MouseEvent) => {
            event.stopPropagation();
            onOpen?.(index);
          }}
        >
          <img class="chat-message-image" src=${image.src} alt=${image.name} @load=${sizeImageFrame} />
        </button>
      </span>`,
    )}
    ${previews}
  </div>`;
}

/** A sent video plays from its stored copy, or from the composer's copy while the message waits. */
function videoSource(file: ShownFile): string | null {
  if (file.path) {
    return storedFileUrl(file.path);
  }
  return file.localId ? getAttachmentPreviewUrl({ id: file.localId } as ComposerAttachment) : null;
}

function isVideo(file: ShownFile): boolean {
  return resolveAttachmentFileIcon(file.name, file.mimeType ?? undefined).family === "video";
}

function cardKind(file: ShownFile): "audio" | "document" | "video" {
  const family = resolveAttachmentFileIcon(file.name, file.mimeType ?? undefined).family;
  return family === "audio" ? "audio" : family === "video" ? "video" : "document";
}

function renderFileCard(file: ShownFile, onOpen?: (file: ShownFile) => void) {
  return renderCompactAttachmentCard({
    kind: cardKind(file),
    label: file.name,
    mimeType: file.mimeType ?? undefined,
    onExpand: onOpen ? () => onOpen(file) : undefined,
    unavailableReason: file.failure ?? undefined,
  });
}

/** A message's videos, as tiles among its pictures: the first frame with a play badge. */
export function renderMessageVideoPreviews(files: readonly ShownFile[], onOpen?: (file: ShownFile) => void) {
  return files.filter(isVideo).map((file) => {
    const src = videoSource(file);
    const card = renderFileCard(file, onOpen);
    return html`<div
      class="chat-image-frame chat-video-preview"
      data-attachment
      .attachmentTarget=${{ kind: "file", file } satisfies AttachmentTarget}
    >
      ${src && onOpen
        ? renderMessageVideoPreview({
            key: JSON.stringify([file.path ?? file.localId ?? file.name, 400, 225]),
            src,
            label: file.name,
            onOpen: () => onOpen(file),
            fallback: card,
          })
        : card}
    </div>`;
  });
}

/** A message's other files as cards, one per row; a pasted text keeps the composer's card. */
export function renderMessageFiles(files: readonly ShownFile[], onOpen?: (file: ShownFile) => void) {
  const shown = files.filter((file) => !isVideo(file));
  if (shown.length === 0) {
    return nothing;
  }
  const hasPreviewChips = shown.some((file) => file.pastedText);
  return html`<div
    class="chat-assistant-attachments ${hasPreviewChips ? "chat-assistant-attachments--preview-chips" : ""}"
  >
    ${repeat(
      shown,
      (file) => file.path ?? file.localId ?? file.name,
      (file) =>
        file.pastedText
          ? html`<div
              class="chat-attachment-thumb chat-attachment-thumb--file"
              data-attachment
              .attachmentTarget=${{ kind: "file", file } satisfies AttachmentTarget}
            >
              ${renderCompactAttachmentFile(
                { fileName: file.name, mimeType: file.mimeType ?? "application/octet-stream", id: file.localId },
                { onOpen: onOpen ? () => onOpen(file) : undefined, subtitle: file.failure ?? undefined },
              )}
            </div>`
          : html`<div data-attachment .attachmentTarget=${{ kind: "file", file } satisfies AttachmentTarget}>
              ${renderFileCard(file, onOpen)}
            </div>`,
    )}
  </div>`;
}
