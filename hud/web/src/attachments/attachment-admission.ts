// One admission funnel for every way a file enters the composer: the picker, a drop, a pasted
// file or image, a long paste. It refuses empty files and files over the backend's limits before
// they are read, skips a file already attached, and keeps a message within its number of files.
import { showToast } from "../lib/toast.ts";
import type { AttachmentLimits, ComposerAttachment } from "./attachment-types.ts";

function skippedFilesToast(prefix: string, skipped: readonly { name: string }[]): void {
  if (skipped.length === 0) {
    return;
  }
  const names = skipped
    .slice(0, 3)
    .map((file) => file.name)
    .join(", ");
  const more = skipped.length > 3 ? ` +${skipped.length - 3}` : "";
  showToast({ message: `${prefix}${names}${more}`, fifo: true });
}

/** Files match when their name, size and type do. */
function fileSignature(name: string, size: number, type: string): string {
  return `${name}\u0000${size}\u0000${type}`;
}

export function admitAttachmentFiles(
  candidates: readonly File[],
  limits: AttachmentLimits | undefined,
  attached: readonly ComposerAttachment[] = [],
): File[] {
  const fileLimit = (file: File) => (file.type.startsWith("image/") ? limits?.maxImageBytes : limits?.maxFileBytes);
  const empty = candidates.filter((file) => file.size === 0);
  const oversized = candidates.filter(
    (file) => file.size > 0 && limits !== undefined && file.size > (fileLimit(file) ?? Infinity),
  );
  const signatures = new Set(
    attached.map((attachment) => fileSignature(attachment.fileName, attachment.sizeBytes, attachment.mimeType)),
  );
  const duplicates: File[] = [];
  const admitted: File[] = [];
  for (const file of candidates) {
    if (empty.includes(file) || oversized.includes(file)) {
      continue;
    }
    const signature = fileSignature(file.name, file.size, file.type || "application/octet-stream");
    if (signatures.has(signature)) {
      duplicates.push(file);
      continue;
    }
    signatures.add(signature);
    admitted.push(file);
  }
  const room = limits === undefined ? admitted.length : Math.max(0, limits.maxFiles - attached.length);
  skippedFilesToast("Could not attach: ", empty);
  skippedFilesToast("Too large to send: ", oversized);
  skippedFilesToast("Skipped duplicate file(s): ", duplicates);
  if (admitted.length > room && limits !== undefined) {
    showToast({ message: `File limit reached: ${limits.maxFiles} files`, fifo: true });
  }
  return admitted.slice(0, room);
}
