import { html, nothing } from "lit";
import { guard } from "lit/directives/guard.js";
import { until } from "lit/directives/until.js";
import { icons } from "../lib/icons.ts";
import { resolveAttachmentFileIcon } from "./attachment-file-icon.ts";
import { getAttachmentVideoPosterUrl } from "./attachment-payload-store.ts";
import type { ComposerAttachment } from "./attachment-types.ts";

/** A second action stated on the card's subtitle line instead of its type. */
export type SubtitleAction = { label: string; onClick: () => void };

type FileCardOptions = {
  /** A click anywhere on the card opens it. */
  onOpen?: () => void;
  openLabel?: string;
  /** Replaces the type label, as a status does. */
  subtitle?: string;
  subtitleAction?: SubtitleAction;
};

function renderVideoPreview(poster: Promise<string | null> | null) {
  return html`
    <span class="chat-attachment-file__preview" aria-hidden="true">
      ${guard([poster], () =>
        until(
          poster?.then((src) =>
            src
              ? html`
                  <img src=${src} alt="" />
                  <span class="chat-attachment-video__play">${icons.play}</span>
                `
              : icons.play,
          ) ?? icons.play,
          icons.play,
        ),
      )}
    </span>
  `;
}

/** A file as a card: its type's icon, its name, and its type or status. */
export function renderCompactAttachmentFile(
  attachment: Pick<ComposerAttachment, "fileName" | "mimeType"> & { id?: string },
  options: FileCardOptions = {},
) {
  const { family, extensionLabel } = resolveAttachmentFileIcon(attachment.fileName || "attachment", attachment.mimeType);
  const name = attachment.fileName || "Attached file";
  const glyph = family === "audio" ? icons.music : icons.fileText;
  const poster =
    family === "video"
      ? attachment.id
        ? getAttachmentVideoPosterUrl(attachment as ComposerAttachment)
        : null
      : null;
  return html`
    <div
      class=${`chat-attachment-file${family === "video" ? " chat-attachment-file--video" : ""}`}
      ?data-openable=${Boolean(options.onOpen)}
      title=${name}
    >
      ${options.onOpen
        ? html`<button
            type="button"
            class="chat-attachment-file__open"
            aria-label=${options.openLabel ?? `Open ${name}`}
            @click=${(event: MouseEvent) => {
              event.stopPropagation();
              options.onOpen?.();
            }}
          ></button>`
        : nothing}
      ${family === "video"
        ? renderVideoPreview(poster)
        : html`<span class="chat-attachment-file__icon" data-family=${family}>${glyph}</span>`}
      <span class="chat-attachment-file__body">
        <span class="chat-attachment-file__name">${name}</span>
        ${options.subtitleAction
          ? html`<button
              type="button"
              class="chat-attachment-text-action"
              @click=${(event: MouseEvent) => {
                event.stopPropagation();
                options.subtitleAction?.onClick();
              }}
            >
              <span class="chat-attachment-text-action__label">${options.subtitleAction.label}</span>
              ${icons.chevronRight}
            </button>`
          : html`<span class="chat-attachment-file__type">${options.subtitle ?? extensionLabel}</span>`}
      </span>
    </div>
  `;
}
