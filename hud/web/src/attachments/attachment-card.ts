// A sent file as a message shows it: the file's type icon, its name, and its type below. The card
// carries no buttons; a click anywhere on it opens the file.
import { html, nothing, type TemplateResult } from "lit";
import {
  renderAttachmentFileIcon,
  resolveAttachmentFileIcon,
  type AttachmentFileVisualMode,
} from "./attachment-file-icon.ts";

type AttachmentCardKind = "audio" | "document" | "image" | "video";

export type AttachmentCardHeaderOptions = {
  kind: AttachmentCardKind;
  label: string;
  mimeType?: string;
  onExpand?: () => void;
  expandLabel?: string;
  visualMode?: AttachmentFileVisualMode;
  /** Replaces the type line, as a status does; the icon is dimmed. */
  unavailableReason?: string;
};

export function renderCompactAttachmentCard(options: AttachmentCardHeaderOptions): TemplateResult {
  return html`<div
    class="chat-assistant-attachment-card chat-assistant-attachment-card--compact"
    ?data-openable=${Boolean(options.onExpand)}
    title=${options.label}
  >
    ${options.onExpand
      ? html`<button
          type="button"
          class="chat-attachment-file__open"
          aria-label=${options.expandLabel ?? `Open ${options.label}`}
          @click=${(event: MouseEvent) => {
            event.stopPropagation();
            options.onExpand?.();
          }}
        ></button>`
      : nothing}
    ${renderAttachmentCardHeader({ ...options, visualMode: "large-placeholder" })}
  </div>`;
}

function attachmentTypeLabel(
  kind: AttachmentCardKind,
  label: string,
  mimeType: string | undefined,
): string {
  if (kind === "audio") {
    return "Audio";
  }
  if (kind === "video") {
    return "Video";
  }
  if (kind === "image") {
    return "Attached file";
  }
  return resolveAttachmentFileIcon(label, mimeType).extensionLabel;
}

export function renderAttachmentCardIcon(options: {
  label: string;
  mimeType?: string;
  visualMode?: AttachmentFileVisualMode;
  unavailable?: boolean;
  loading?: boolean;
}) {
  return renderAttachmentFileIcon({
    filename: options.label,
    mimeType: options.mimeType,
    mode: options.visualMode ?? "large-placeholder",
    unavailable: options.unavailable,
    loading: options.loading,
  });
}

export function renderAttachmentCardHeader(options: AttachmentCardHeaderOptions): TemplateResult {
  const typeLabel = attachmentTypeLabel(options.kind, options.label, options.mimeType);
  const metadata = options.unavailableReason ?? typeLabel;
  return html`
    <div class="chat-assistant-attachment-card__header">
      <div class="chat-assistant-attachment-card__identity">
        ${renderAttachmentCardIcon({
          label: options.label,
          mimeType: options.mimeType,
          visualMode: options.visualMode,
          unavailable: options.unavailableReason !== undefined,
        })}
        <span class="chat-assistant-attachment-card__details">
          <span class="chat-assistant-attachment-card__title">${options.label}</span>
          <span class="chat-assistant-attachment-card__meta">${metadata}</span>
        </span>
      </div>
    </div>
  `;
}
