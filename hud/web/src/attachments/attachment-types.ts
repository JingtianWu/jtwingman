/** A file in the composer: what the user attached, read in the page until it is sent. */
export type ComposerAttachment = {
  id: string;
  /** A long paste becomes a text file of its own. */
  origin: "file" | "paste";
  mimeType: string;
  fileName: string;
  sizeBytes: number;
};

/** What one message may carry, as the backend reports it. */
export type AttachmentLimits = {
  maxFiles: number;
  maxFileBytes: number;
  maxImageBytes: number;
};

export function isImageAttachment(attachment: Pick<ComposerAttachment, "mimeType">): boolean {
  return attachment.mimeType.startsWith("image/");
}
