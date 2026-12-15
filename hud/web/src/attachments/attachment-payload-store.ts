import type { ComposerAttachment } from "./attachment-types.ts";
import { requestVideoPoster } from "./video-poster.ts";

export type AttachmentPayload = {
  blob?: Blob;
  dataUrl?: string;
  previewUrl?: string;
  videoPoster?: {
    controller: AbortController;
    promise: Promise<string | null>;
    url?: string;
  };
};

// Teardown needs synchronous release without loading media preparation.
const payloads = new Map<string, AttachmentPayload>();

function revokeObjectUrl(url: string | undefined): void {
  if (!url || typeof URL === "undefined" || typeof URL.revokeObjectURL !== "function") {
    return;
  }
  URL.revokeObjectURL(url);
}

function releaseVideoPoster(payload: AttachmentPayload): void {
  payload.videoPoster?.controller.abort();
  revokeObjectUrl(payload.videoPoster?.url);
}

export function releaseAttachmentPayload(id: string): void {
  const payload = payloads.get(id);
  if (!payload) {
    return;
  }
  releaseVideoPoster(payload);
  revokeObjectUrl(payload.previewUrl);
  payloads.delete(id);
}

export function releaseAttachmentPayloads(attachments: readonly ComposerAttachment[] = []): void {
  for (const attachment of attachments) {
    releaseAttachmentPayload(attachment.id);
  }
}

function createObjectUrl(blob: Blob): string | undefined {
  if (typeof URL === "undefined" || typeof URL.createObjectURL !== "function") {
    return undefined;
  }
  return URL.createObjectURL(blob);
}

export function registerAttachmentPayload(params: {
  attachment: ComposerAttachment;
  dataUrl: string;
  file: File;
}): ComposerAttachment {
  releaseAttachmentPayload(params.attachment.id);
  payloads.set(params.attachment.id, {
    blob: params.file,
    dataUrl: params.dataUrl,
  });
  return params.attachment;
}

export function getAttachmentDataUrl(attachment: ComposerAttachment): string | null {
  return payloads.get(attachment.id)?.dataUrl ?? null;
}

export function getAttachmentBlob(attachment: ComposerAttachment): Blob | null {
  return payloads.get(attachment.id)?.blob ?? null;
}

export function getAttachmentVideoPosterUrl(attachment: ComposerAttachment): Promise<string | null> | null {
  const payload = payloads.get(attachment.id);
  if (payload?.videoPoster) {
    return payload.videoPoster.promise;
  }
  // Use retained Files; never reconstruct a data URL just for a poster.
  if (!(payload?.blob instanceof File) || payload.blob.size > 512 * 1024 * 1024) {
    return null;
  }
  const file = payload.blob;
  const src = createObjectUrl(file);
  if (!src) {
    return null;
  }
  const controller = new AbortController();
  const poster: NonNullable<AttachmentPayload["videoPoster"]> = {
    controller,
    promise: requestVideoPoster({
      key: file,
      src,
      width: 54,
      height: 54,
      signal: controller.signal,
    })
      .then((blob) => {
        if (!blob || payloads.get(attachment.id)?.videoPoster !== poster) {
          return null;
        }
        poster.url = createObjectUrl(blob);
        return poster.url ?? null;
      })
      .finally(() => revokeObjectUrl(src)),
  };
  payload.videoPoster = poster;
  return poster.promise;
}

// Allocate once when presented, so a stale read cannot leak a preview URL.
export function getAttachmentPreviewUrl(attachment: ComposerAttachment): string | null {
  const preview = payloads.get(attachment.id)?.previewUrl;
  if (preview) {
    return preview;
  }
  const blob = getAttachmentBlob(attachment);
  const objectUrl = blob && createObjectUrl(blob);
  if (objectUrl) {
    payloads.set(attachment.id, { ...payloads.get(attachment.id), previewUrl: objectUrl });
  }
  return objectUrl ?? getAttachmentDataUrl(attachment);
}

export function generateAttachmentId(): string {
  return `att-${Date.now()}-${Math.random().toString(36).slice(2, 9)}`;
}

export function encodeTextAsDataUrl(text: string): string {
  const bytes = new TextEncoder().encode(text);
  const chunks: string[] = [];
  const chunkSize = 0x8000;
  for (let offset = 0; offset < bytes.length; offset += chunkSize) {
    chunks.push(String.fromCharCode(...bytes.subarray(offset, offset + chunkSize)));
  }
  return `data:text/plain;base64,${btoa(chunks.join(""))}`;
}

export function readTextFromDataUrl(dataUrl: string): string | null {
  const match = /^data:([^,]*),(.*)$/s.exec(dataUrl);
  if (!match) {
    return null;
  }
  const metadata = match[1];
  const payload = match[2];
  if (metadata === undefined || payload === undefined) {
    return null;
  }
  if (metadata.toLowerCase().includes(";base64")) {
    try {
      const binary = atob(payload);
      const bytes = Uint8Array.from(binary, (char) => char.charCodeAt(0));
      return new TextDecoder().decode(bytes);
    } catch {
      return null;
    }
  }
  try {
    return decodeURIComponent(payload.replace(/\+/g, "%20"));
  } catch {
    return null;
  }
}
