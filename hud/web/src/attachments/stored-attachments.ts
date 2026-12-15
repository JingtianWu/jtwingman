// What a recorded message holds, rebuilt for the chat: the typed text, each file's block, and the
// images, as the backend stores them under the data folder. The shell serves those files to the
// page and opens, reveals or copies them on request.
import type { UserInput } from "../protocol/v2/UserInput";
import { isPastedTextFile } from "./pasted-text.ts";

const ATTACHMENT_SCHEME = "jt-attachment";
const FILE_PLACEHOLDER_PREFIX = "[File: ";

type StoredImage = {
  path: string;
  /** The name the image is shown under: a HEIC photo's copy keeps the photo's name. */
  name: string;
};

type StoredFile = {
  name: string;
  mimeType: string | null;
  path: string;
  /** Where the backend saved the text it read from the file, when that is not the file. */
  fullTextPath: string | null;
  /** Why JT could not read or analyze the file. */
  failure: string | null;
  pastedText: boolean;
};

type StoredMessage = {
  text: string;
  images: StoredImage[];
  files: StoredFile[];
};

export type AttachmentAction = "open" | "reveal" | "copy";

/** A stored file as the page loads it, through the shell. */
export function storedFileUrl(path: string): string {
  return `${ATTACHMENT_SCHEME}://file${path.split("/").map(encodeURIComponent).join("/")}`;
}

/**
 * Opening and revealing collapse the HUD first; copying puts the file itself on the clipboard.
 * Resolves with whether the shell did it.
 */
export async function askShellAbout(action: AttachmentAction, path: string): Promise<boolean> {
  const handler = window.webkit?.messageHandlers.attachment;
  if (!handler) {
    return false;
  }
  try {
    const reply: unknown = await handler.postMessage({ type: action, path });
    return typeof reply === "object" && reply !== null && (reply as { ok?: unknown }).ok === true;
  } catch {
    return false;
  }
}

/**
 * Whether a stored PDF can be drawn: the shell reads it with the parser the web view's PDF view
 * uses. Only a clear no counts; without an answer the PDF shows as before.
 */
export async function storedPdfReadable(path: string): Promise<boolean> {
  const handler = window.webkit?.messageHandlers.attachment;
  if (!handler) {
    return true;
  }
  try {
    const reply: unknown = await handler.postMessage({ type: "check-pdf", path });
    return !(typeof reply === "object" && reply !== null && (reply as { readable?: unknown }).readable === false);
  } catch {
    return true;
  }
}

function unescapeAttribute(value: string): string {
  return value
    .replaceAll("&lt;", "<")
    .replaceAll("&gt;", ">")
    .replaceAll("&quot;", '"')
    .replaceAll("&apos;", "'")
    .replaceAll("&amp;", "&");
}

/** What the backend says in a block that could not be read or analyzed. */
function failureOf(body: string): string | null {
  if (body === "[Attachment could not be read]") {
    return "Couldn't be read";
  }
  return /^\[(Audio|Image|Video) attachment could not be analyzed\]$/.test(body) ? "Couldn't be analyzed" : null;
}

/** A file's block: `<file name="…" mime="…" path="…" full-text="…">`, its body, `</file>`. */
function parseBlock(text: string): StoredFile | null {
  const newline = text.indexOf("\n");
  if (!text.startsWith("<file ") || newline < 0 || !text.endsWith("</file>")) {
    return null;
  }
  const head = text.slice(0, newline);
  const attributes = new Map<string, string>();
  for (const match of head.matchAll(/([a-z][a-z-]*)="([^"]*)"/g)) {
    attributes.set(match[1]!, unescapeAttribute(match[2]!));
  }
  const name = attributes.get("name");
  const path = attributes.get("path");
  if (!name || !path) {
    return null;
  }
  const body = text.slice(newline + 1, text.length - "\n</file>".length);
  const mimeType = attributes.get("mime") ?? null;
  return {
    name,
    mimeType,
    path,
    fullTextPath: attributes.get("full-text") ?? null,
    failure: failureOf(body),
    pastedText: isPastedTextFile(name, mimeType),
  };
}

function isAttachmentBlock(input: Extract<UserInput, { type: "text" }>): boolean {
  return input.text_elements.some((element) => element.placeholder?.startsWith(FILE_PLACEHOLDER_PREFIX));
}

function baseName(path: string): string {
  return path.slice(path.lastIndexOf("/") + 1);
}

/**
 * The parts of a recorded user message. A scanned PDF's page images follow its block; they are
 * JT's own reading and are not shown. A HEIC photo is recorded as its JPEG copy.
 */
export function parseStoredMessage(content: readonly UserInput[]): StoredMessage {
  const typed: string[] = [];
  const images: StoredImage[] = [];
  const files: StoredFile[] = [];
  for (const input of content) {
    if (input.type === "text") {
      const file = isAttachmentBlock(input) ? parseBlock(input.text) : null;
      if (file) {
        files.push(file);
      } else {
        typed.push(input.text);
      }
    } else if (input.type === "localImage") {
      const pageOf = files.find((file) => input.path.startsWith(`${file.path}.page-`));
      if (pageOf) {
        continue;
      }
      const name = baseName(input.path).replace(/(\.hei[cf])\.jpg$/i, "$1");
      images.push({ path: input.path, name });
    }
  }
  return { text: typed.join("\n"), images, files };
}
