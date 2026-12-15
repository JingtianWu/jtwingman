// A file previewed inside JT, over the darkened display: text as text, audio and video in players,
// Word, RTF and ODT as the text JT read from them, PDFs as the web view shows them. Any other file
// shows what it is and offers to open or reveal it.
import { html, LitElement, nothing, type PropertyValues } from "lit";
import { customElement, property, state } from "lit/decorators.js";
import { unsafeHTML } from "lit/directives/unsafe-html.js";
import { renderCopyButton } from "../lib/copy-button.ts";
import { renderModalDialog } from "../lib/modal-dialog.ts";
import { withPromiseModalHost } from "../lib/promise-modal-host.ts";
import { markdownBlocks } from "../markdown/markdown-blocks.ts";
import { handleMarkdownCodeBlockClick } from "../markdown/markdown-code-blocks.ts";
import { toSanitizedMarkdownHtml } from "../markdown/markdown.ts";
import { fileExtension, resolveAttachmentFileIcon } from "./attachment-file-icon.ts";
import { askShellAbout, storedFileUrl, storedPdfReadable } from "./stored-attachments.ts";
import "./audio-player.ts";
import "./image-viewer.ts";

/** Text previews read at most this much. */
const TEXT_PREVIEW_MAX_BYTES = 256 * 1024;
const TEXT_READ_TIMEOUT_MS = 10_000;

type PreviewFile = {
  name: string;
  mimeType: string | null;
  /** The stored copy; absent while the message waits for its record. */
  path?: string;
  /** Where the backend saved the text it read from the file. */
  fullTextPath?: string | null;
  /** The page's own copy, for a file not stored yet. */
  localSrc?: string;
};

type PreviewKind = "text" | "document" | "pdf" | "audio" | "video" | "none";

export function isTextAttachment(rawMimeType: string, filename: string): boolean {
  const mimeType = rawMimeType.split(";", 1)[0]?.trim().toLowerCase() ?? "";
  if (mimeType.startsWith("text/")) {
    return true;
  }
  if (/^application\/(?:(?:[\w.-]+\+)?(?:json|xml)|javascript|x-javascript|yaml|x-yaml)$/.test(mimeType)) {
    return true;
  }
  return (
    (!mimeType || mimeType === "application/octet-stream") &&
    /\.(?:txt|md|markdown|html?|log|csv|tsv|json|jsonl|xml|yaml|yml)$/i.test(filename)
  );
}

const DOCUMENT_EXTENSIONS = new Set(["doc", "docx", "rtf", "odt"]);

function previewKindOf(file: PreviewFile): PreviewKind {
  const mimeType = file.mimeType?.split(";", 1)[0]?.trim().toLowerCase() ?? "";
  const family = resolveAttachmentFileIcon(file.name, mimeType).family;
  if (family === "video" || mimeType.startsWith("video/")) {
    return "video";
  }
  if (family === "audio" || mimeType.startsWith("audio/")) {
    return "audio";
  }
  if (mimeType === "application/pdf" || fileExtension(file.name) === "pdf") {
    return "pdf";
  }
  if (DOCUMENT_EXTENSIONS.has(fileExtension(file.name) ?? "") && file.fullTextPath) {
    return "document";
  }
  if (isTextAttachment(mimeType, file.name)) {
    return "text";
  }
  return "none";
}

function sourceOf(file: PreviewFile): string {
  return file.localSrc ?? (file.path ? storedFileUrl(file.path) : "");
}

export async function readResponseBytesWithinLimit(response: Response, maxBytes: number): Promise<ArrayBuffer | null> {
  const contentLengthHeader = response.headers.get("Content-Length");
  const contentLength = contentLengthHeader === null ? undefined : Number(contentLengthHeader);
  if (contentLength !== undefined && Number.isFinite(contentLength) && contentLength > maxBytes) {
    await response.body?.cancel().catch(() => undefined);
    return null;
  }
  const reader = response.body?.getReader();
  if (!reader) {
    return null;
  }
  const chunks: Uint8Array[] = [];
  let totalBytes = 0;
  try {
    while (true) {
      const { done, value } = await reader.read();
      if (done) {
        break;
      }
      if (value.byteLength > maxBytes - totalBytes) {
        await reader.cancel().catch(() => undefined);
        return null;
      }
      chunks.push(value);
      totalBytes += value.byteLength;
    }
  } finally {
    reader.releaseLock();
  }
  const combined = new Uint8Array(totalBytes);
  let offset = 0;
  for (const chunk of chunks) {
    combined.set(chunk, offset);
    offset += chunk.byteLength;
  }
  return combined.buffer;
}

/** A text file's text, if it is UTF-8 and small enough to preview. */
export async function readAttachmentText(src: string, signal: AbortSignal): Promise<string> {
  const timeoutController = new AbortController();
  const timeout = setTimeout(() => timeoutController.abort(), TEXT_READ_TIMEOUT_MS);
  try {
    const response = await fetch(src, { signal: AbortSignal.any([signal, timeoutController.signal]) });
    if (!response.ok) {
      await response.body?.cancel();
      throw new Error("Text attachment unavailable");
    }
    const bytes = await readResponseBytesWithinLimit(response, TEXT_PREVIEW_MAX_BYTES);
    if (!bytes) {
      throw new Error("Text attachment exceeds preview limit");
    }
    const text = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true }).decode(bytes);
    if (text.includes("\0")) {
      throw new Error("Binary attachment");
    }
    return text;
  } finally {
    clearTimeout(timeout);
  }
}

/** A stored file's size, from the shell's answer to a one-byte read. */
async function storedFileSize(src: string): Promise<number | undefined> {
  try {
    const response = await fetch(src, { headers: { Range: "bytes=0-0" } });
    await response.body?.cancel();
    const total = /\/(\d+)$/.exec(response.headers.get("Content-Range") ?? "")?.[1];
    return total === undefined ? undefined : Number(total);
  } catch {
    return undefined;
  }
}

function formatBytes(bytes: number): string {
  if (bytes >= 1048576) {
    return `${(bytes / 1048576).toFixed(1)} MB`;
  }
  if (bytes >= 1024) {
    return `${(bytes / 1024).toFixed(1)} KB`;
  }
  return `${bytes} B`;
}

@customElement("jt-text-preview")
export class JtTextPreview extends LitElement {
  @property() src = "";
  @property() label = "";
  @property() mimeType = "";
  /** Shown as plain text, whatever its type. */
  @property({ type: Boolean }) plainText = false;
  @state() private text: string | null = null;
  @state() private failed = false;
  private abortController: AbortController | undefined;
  private loadVersion = 0;

  createRenderRoot() {
    return this;
  }

  override disconnectedCallback(): void {
    this.cancelLoad();
    super.disconnectedCallback();
  }

  override willUpdate(changed: PropertyValues<this>): void {
    if (changed.has("src")) {
      this.cancelLoad();
      this.text = null;
      this.failed = false;
      if (this.src) {
        void this.loadText();
      }
    }
  }

  private cancelLoad(): void {
    this.loadVersion += 1;
    this.abortController?.abort();
    this.abortController = undefined;
  }

  private async loadText(): Promise<void> {
    const version = this.loadVersion;
    const controller = new AbortController();
    this.abortController = controller;
    try {
      const text = await readAttachmentText(this.src, controller.signal);
      if (version === this.loadVersion && this.isConnected) {
        this.text = text;
      }
    } catch {
      if (version === this.loadVersion && this.isConnected) {
        this.text = null;
        this.failed = true;
      }
    }
  }

  override render() {
    if (this.failed) {
      return html`<p class="file-preview__note" role="status">
        Could not preview this file. Text previews require UTF-8 files up to 256 KiB.
      </p>`;
    }
    if (this.text === null) {
      return html`<div class="file-preview__loading" role="status" aria-label="Loading"></div>`;
    }
    const mimeType = this.mimeType.split(";", 1)[0]?.trim().toLowerCase();
    const markdown =
      !this.plainText &&
      (mimeType === "text/markdown" || mimeType === "text/x-markdown" || /\.(?:md|markdown)$/i.test(this.label));
    return html`
      <div class="file-preview__text-actions">${renderCopyButton(this.text, "Copy")}</div>
      ${markdown
        ? html`<article
            class="file-preview__markdown chat-text"
            aria-label=${this.label}
            ${markdownBlocks()}
            @click=${handleMarkdownCodeBlockClick}
          >
            ${unsafeHTML(
              toSanitizedMarkdownHtml(this.text, {
                mode: "document",
                remoteImages: false,
                codeBlockInteraction: "interactive",
              }),
            )}
          </article>`
        : html`<pre class="file-preview__text" tabindex="0" aria-label=${this.label}>${this.text}</pre>`}
    `;
  }
}

/** The header already names the file, its type and size. */
function renderUnavailable(file: PreviewFile) {
  const stored = file.path;
  return html`<div class="file-preview__unavailable">
    <p class="file-preview__note">Preview unavailable</p>
    ${stored
      ? html`<div class="exec-approval-actions">
          <button type="button" class="btn primary" @click=${() => void askShellAbout("open", stored)}>Open</button>
          <button type="button" class="btn" @click=${() => void askShellAbout("reveal", stored)}>Show in Finder</button>
        </div>`
      : nothing}
  </div>`;
}

/** Shows a file over the darkened display; resolves when it closes. */
export function showFilePreview(file: PreviewFile): Promise<void> {
  const kind = previewKindOf(file);
  const src = sourceOf(file);
  return withPromiseModalHost<void>({ value: undefined }, (modal) => {
    let unavailable = kind === "none" || !src;
    // A PDF waits for the shell to say it can be drawn; one that cannot would show a blank page.
    let pdfChecked = kind !== "pdf" || !file.path;
    let size: number | undefined;
    const fail = () => {
      unavailable = true;
      paint();
    };
    const { extensionLabel } = resolveAttachmentFileIcon(file.name, file.mimeType ?? undefined);
    const meta = () => [extensionLabel, size === undefined ? undefined : formatBytes(size)].filter(Boolean).join(" · ");
    const body = () => {
      if (unavailable) {
        return renderUnavailable(file);
      }
      switch (kind) {
        case "video":
          return html`<jt-image-viewer
            mediaKind="video"
            src=${src}
            .imageTitle=${file.name}
            @image-viewer-close=${() => modal.finish()}
            @image-viewer-unavailable=${fail}
          ></jt-image-viewer>`;
        case "audio":
          return html`<jt-audio-player .src=${src} .label=${file.name} .onUnavailable=${fail}></jt-audio-player>`;
        case "pdf":
          return pdfChecked
            ? html`<iframe class="file-preview__frame" src=${src} title=${`Preview: ${file.name}`}></iframe>`
            : html`<div class="file-preview__loading" role="status" aria-label="Loading"></div>`;
        case "document":
          return html`<jt-text-preview
            .src=${storedFileUrl(file.fullTextPath ?? "")}
            .label=${file.name}
            .mimeType=${"text/plain"}
            .plainText=${true}
          ></jt-text-preview>`;
        case "text":
          return html`<jt-text-preview .src=${src} .label=${file.name} .mimeType=${file.mimeType ?? ""}></jt-text-preview>`;
        case "none":
          return renderUnavailable(file);
      }
    };
    const paint = () =>
      modal.render(() =>
        renderModalDialog({
          label: file.name,
          description: "File preview",
          className: kind === "video" && !unavailable ? "jt-modal--viewer" : "jt-modal--preview",
          onCancel: () => modal.finish(),
          content:
            kind === "video" && !unavailable
              ? body()
              : html`<section class="file-preview">
                  <header class="file-preview__header">
                    <div class="file-preview__title" title=${file.name}>${file.name}</div>
                    <div class="file-preview__meta">${meta()}</div>
                  </header>
                  <div class="file-preview__body">${body()}</div>
                </section>`,
        }),
      );
    paint();
    if (!pdfChecked && file.path) {
      void storedPdfReadable(file.path).then((readable) => {
        if (modal.settled) {
          return;
        }
        pdfChecked = true;
        if (readable) {
          paint();
        } else {
          fail();
        }
      });
    }
    if (file.path && src) {
      void storedFileSize(src).then((bytes) => {
        if (!modal.settled && bytes !== undefined) {
          size = bytes;
          paint();
        }
      });
    }
  });
}

declare global {
  interface HTMLElementTagNameMap {
    "jt-text-preview": JtTextPreview;
  }
}
