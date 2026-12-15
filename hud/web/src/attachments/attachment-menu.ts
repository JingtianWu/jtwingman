// What a sent attachment's right-click menu offers: Preview, Open in its app, Show in Finder and
// Copy. Opening and revealing bring another app forward, so the shell collapses the HUD first.
import { beginClipboardCopy, copyToClipboard } from "../lib/clipboard.ts";
import { showToast } from "../lib/toast.ts";
import { showFilePreview } from "./file-preview.ts";
import { showImageViewer } from "./image-viewer.ts";
import { askShellAbout, storedFileUrl } from "./stored-attachments.ts";
import type { AttachmentTarget } from "./sent-attachments.ts";

type AttachmentMenuAction = { label: string; run: () => void };

async function convertImageBlobToPng(blob: Blob): Promise<Blob> {
  if (blob.type === "image/png") {
    return blob;
  }
  const bitmap = await createImageBitmap(blob);
  try {
    const canvas = document.createElement("canvas");
    canvas.width = bitmap.width;
    canvas.height = bitmap.height;
    const context = canvas.getContext("2d");
    if (!context) {
      throw new Error("image conversion context is unavailable");
    }
    context.drawImage(bitmap, 0, 0);
    return await new Promise<Blob>((resolve, reject) => {
      canvas.toBlob((converted) => (converted ? resolve(converted) : reject(new Error("image conversion failed"))), "image/png");
    });
  } finally {
    bitmap.close();
  }
}

// A copy that succeeds says nothing; only a failure is shown.

/** The picture itself, as PNG. */
async function copyImage(src: string): Promise<void> {
  beginClipboardCopy();
  try {
    if (!navigator.clipboard?.write || typeof ClipboardItem === "undefined") {
      throw new Error("image clipboard is unavailable");
    }
    const png = fetch(src)
      .then((response) => response.blob())
      .then(convertImageBlobToPng);
    void png.catch(() => {});
    await navigator.clipboard.write([new ClipboardItem({ "image/png": png })]);
  } catch {
    showToast({ message: "Could not copy this image. Check clipboard access and try again." });
  }
}

/** The file itself, as Finder copies it; the shell says whether it did. */
async function copyFile(path: string): Promise<void> {
  if (!(await askShellAbout("copy", path))) {
    showToast({ message: "Copy failed" });
  }
}

/** A pasted text's own text. */
async function copyText(src: string): Promise<void> {
  try {
    const text = await (await fetch(src)).text();
    if (!(await copyToClipboard(text))) {
      showToast({ message: "Copy failed" });
    }
  } catch {
    showToast({ message: "Copy failed" });
  }
}

export function attachmentMenuActions(target: AttachmentTarget): AttachmentMenuAction[] {
  if (target.kind === "image") {
    const image = target.images[target.index];
    if (!image) {
      return [];
    }
    const path = image.path;
    return [
      ...(target.inViewer ? [] : [{ label: "Preview", run: () => void showImageViewer(target.images, target.index) }]),
      ...(path
        ? [
            { label: "Open", run: () => void askShellAbout("open", path) },
            { label: "Show in Finder", run: () => void askShellAbout("reveal", path) },
          ]
        : []),
      { label: "Copy", run: () => void copyImage(image.src) },
    ];
  }
  const file = target.file;
  const path = file.path;
  if (!path) {
    return [];
  }
  return [
    { label: "Preview", run: () => void showFilePreview({ name: file.name, mimeType: file.mimeType, path, fullTextPath: file.fullTextPath }) },
    { label: "Open", run: () => void askShellAbout("open", path) },
    { label: "Show in Finder", run: () => void askShellAbout("reveal", path) },
    {
      label: "Copy",
      run: () => void (file.pastedText ? copyText(storedFileUrl(path)) : copyFile(path)),
    },
  ];
}
