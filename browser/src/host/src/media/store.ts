// Media store persists loaded media files and metadata for later references.
import crypto from "node:crypto";
import fs from "node:fs/promises";
import path from "node:path";
import { sanitizeUntrustedFileName } from "@openclaw/fs-safe/advanced";
import { fileStore } from "@openclaw/fs-safe/store";
import { extnameFromAnyPath, nameFromAnyPath } from "../../packages/media-core/src/file-name.js";
import {
  detectMime,
  extensionForMime,
  getFileExtension,
  normalizeMimeType,
} from "../../packages/media-core/src/mime.js";
import { truncateUtf16Safe } from "../../packages/normalization-core/src/utf16-slice.js";
import { isPathInside } from "../infra/fs-safe.js";
import { retryAsync } from "../infra/retry.js";
import { captureChannelReadScope } from "../shared/channel-read-authority.js";
import { resolveConfigDir } from "../utils.js";
import { MEDIA_FILE_MODE, SaveMediaSourceError } from "./store.shared.js";

/** Default per-file media-store byte cap used by store and plugin SDK callers. */
export const MEDIA_MAX_BYTES = 5 * 1024 * 1024;
// The outgoing tree is owned by the SQLite managed-media reaper: originals
// there are referenced by durable chat-history records, and the legacy
// records/*.json files are the pre-SQLite migration barrier. An mtime-only
// sweep would delete both out from under that reaper.
// Match delivery-queue orphan grace: staged files get a full day to reach
// every direct, streamed, fan-out, or queue-owned delivery path.

function resolveMediaSubdir(subdir: string, caller: string): string {
  if (typeof subdir !== "string") {
    throw new Error(`${caller}: unsafe media subdir: ${JSON.stringify(subdir)}`);
  }
  if (!subdir || subdir === ".") {
    return "";
  }
  if (
    subdir.includes("\0") ||
    path.isAbsolute(subdir) ||
    path.posix.isAbsolute(subdir) ||
    path.win32.isAbsolute(subdir)
  ) {
    throw new Error(`${caller}: unsafe media subdir: ${JSON.stringify(subdir)}`);
  }
  const segments = subdir.split(/[\\/]+/u);
  if (segments.some((segment) => !segment || segment === "." || segment === "..")) {
    throw new Error(`${caller}: unsafe media subdir: ${JSON.stringify(subdir)}`);
  }
  return path.posix.join(...segments);
}

function resolveMediaScopedDir(subdir: string, caller: string): string {
  const mediaDir = getMediaDir();
  const safeSubdir = resolveMediaSubdir(subdir, caller);
  const dir = safeSubdir ? path.join(mediaDir, safeSubdir) : mediaDir;
  if (!isPathInside(mediaDir, dir)) {
    throw new Error(`${caller}: media subdir escapes media directory: ${JSON.stringify(subdir)}`);
  }
  return dir;
}

function resolveMediaRelativePath(id: string, subdir: string, caller: string): string {
  if (!id || id.includes("/") || id.includes("\\") || id.includes("\0") || id === "..") {
    throw new Error(`${caller}: unsafe media ID: ${JSON.stringify(id)}`);
  }
  const safeSubdir = resolveMediaSubdir(subdir, caller);
  return safeSubdir ? path.posix.join(safeSubdir, id) : id;
}

function openMediaStore(maxBytes = MEDIA_MAX_BYTES, rootDir = getMediaDir()) {
  return fileStore({
    rootDir,
    dirMode: 0o700,
    maxBytes,
    mode: MEDIA_FILE_MODE,
  });
}

/**
 * Sanitize a filename for cross-platform safety.
 * Removes chars unsafe on Windows/SharePoint/all platforms.
 * Keeps: alphanumeric, dots, hyphens, underscores, Unicode letters/numbers.
 */
function sanitizeFilename(name: string): string {
  // Store keys require NFC; source filesystem paths keep their original spelling.
  // The nonempty fallback collapses to an empty prefix below for UUID-only keys.
  const base = sanitizeUntrustedFileName(name, "_").normalize("NFC");
  const sanitized = base.replace(/[^\p{L}\p{N}._-]+/gu, "_");
  return truncateUtf16Safe(sanitized.replace(/_+/g, "_").replace(/^_|_$/g, ""), 60);
}

/** Returns the configured absolute media-store root without creating it. */
export function getMediaDir() {
  return path.join(resolveConfigDir(), "media");
}

/** Creates the configured media-store root with private directory permissions. */
export async function ensureMediaDir() {
  const mediaDir = getMediaDir();
  await fs.mkdir(mediaDir, { recursive: true, mode: 0o700 });
  return mediaDir;
}

function findErrorWithCode(err: unknown, code: string): NodeJS.ErrnoException | undefined {
  if (!(err instanceof Error)) {
    return undefined;
  }
  if ("code" in err && err.code === code) {
    return err as NodeJS.ErrnoException;
  }
  return findErrorWithCode(err.cause, code);
}

function hasRecoverableMissingMediaDirCause(err: unknown): boolean {
  // Recursive mkdir repairs only the ENOENT race where cleanup pruned the directory.
  // Structural ENOTDIR and generic fs-safe absence remain terminal diagnostics.
  return findErrorWithCode(err, "ENOENT") !== undefined;
}

async function retryAfterRecreatingDir<T>(
  dir: string,
  run: () => Promise<T>,
  canRetry: () => boolean = () => true,
): Promise<T> {
  return await retryAsync(
    async () => {
      try {
        return await run();
      } catch (err) {
        throw findErrorWithCode(err, "ENOSPC") ?? err;
      }
    },
    {
      attempts: 2,
      minDelayMs: 0,
      maxDelayMs: 0,
      shouldRetry: (err) => canRetry() && hasRecoverableMissingMediaDirCause(err),
      onRetry: async () => {
        // Cleanup can prune the directory between mkdir and file open. Recreate
        // it once; further failures remain terminal instead of looping.
        await fs.mkdir(dir, { recursive: true, mode: 0o700 });
      },
    },
  );
}

/** Media-store file metadata returned after bytes are persisted under a safe media ID. */
export type SavedMedia = {
  id: string;
  path: string;
  size: number;
  contentType?: string;
};

function buildSavedMediaId(params: {
  baseId: string;
  ext: string;
  originalFilename?: string;
}): string {
  if (!params.originalFilename) {
    return params.ext ? `${params.baseId}${params.ext}` : params.baseId;
  }

  const base = nameFromAnyPath(params.originalFilename);
  const sanitized = sanitizeFilename(base);
  return sanitized
    ? `${sanitized}---${params.baseId}${params.ext}`
    : `${params.baseId}${params.ext}`;
}

function safeOriginalFilenameExtension(originalFilename?: string): string | undefined {
  if (!originalFilename) {
    return undefined;
  }
  const ext = extnameFromAnyPath(originalFilename);
  return /^\.[a-z0-9]{1,16}$/i.test(ext) ? ext : undefined;
}

function extensionForAuthoritativeHeaderMime(contentType?: string): string | undefined {
  const mime = normalizeMimeType(contentType);
  if (!mime || mime === "application/octet-stream" || mime === "binary/octet-stream") {
    return undefined;
  }
  if (mime === "application/zip") {
    return undefined;
  }
  return extensionForMime(mime);
}

function isGenericContainerMime(mime?: string): boolean {
  return mime === "application/zip" || mime === "application/octet-stream";
}

function isImageHeaderMime(contentType?: string): boolean {
  return normalizeMimeType(contentType)?.startsWith("image/") === true;
}

function resolveSavedMediaExtension(params: {
  detectedMime?: string;
  headerExt?: string;
  contentType?: string;
  originalFilename?: string;
  detectionFilePathHint?: string;
}): string {
  const trustedHeaderExt =
    params.headerExt &&
    isGenericContainerMime(params.detectedMime) &&
    isImageHeaderMime(params.contentType)
      ? undefined
      : params.headerExt;
  return (
    trustedHeaderExt ??
    extensionForMime(params.detectedMime) ??
    safeOriginalFilenameExtension(params.originalFilename) ??
    getFileExtension(params.detectionFilePathHint) ??
    ""
  );
}

async function writeSavedMediaBuffer(params: {
  subdir: string;
  id: string;
  buffer: Buffer;
  assertCommitAllowed?: () => void;
}): Promise<string> {
  params.assertCommitAllowed?.();
  const readScope = captureChannelReadScope();
  readScope?.assertCurrent();
  const dir = resolveMediaScopedDir(params.subdir, "writeSavedMediaBuffer");
  const relativePath = resolveMediaRelativePath(params.id, params.subdir, "writeSavedMediaBuffer");
  return await retryAfterRecreatingDir(dir, async () => {
    if (readScope || params.assertCommitAllowed) {
      const { writeReadScopeMedia } = await import("./store.read-scope.js");
      await writeReadScopeMedia({
        dir,
        tempPrefix: `.${params.id}`,
        scope: readScope,
        assertCommitAllowed: params.assertCommitAllowed,
        durable: true,
        write: async (handle) => {
          readScope?.assertCurrent();
          params.assertCommitAllowed?.();
          await handle.writeFile(params.buffer);
          return { id: params.id };
        },
      });
      return path.join(dir, params.id);
    }
    return await openMediaStore(params.buffer.byteLength).write(relativePath, params.buffer, {
      tempPrefix: `.${params.id}`,
    });
  });
}

/** Saves an in-memory media buffer under a UUID-backed media ID. */
export async function saveMediaBuffer(
  buffer: Buffer,
  contentType?: string,
  subdir = "inbound",
  maxBytes = MEDIA_MAX_BYTES,
  originalFilename?: string,
  detectionFilePathHint?: string,
  options?: { assertCommitAllowed?: () => void },
): Promise<SavedMedia> {
  options?.assertCommitAllowed?.();
  if (buffer.byteLength > maxBytes) {
    throw SaveMediaSourceError.tooLarge(maxBytes);
  }
  const dir = resolveMediaScopedDir(subdir, "saveMediaBuffer");
  await fs.mkdir(dir, { recursive: true, mode: 0o700 });
  const uuid = crypto.randomUUID();
  const headerExt = extensionForAuthoritativeHeaderMime(contentType);
  const mime = await detectMime({
    buffer,
    headerMime: contentType,
    filePath: originalFilename ?? detectionFilePathHint,
  });
  const ext = resolveSavedMediaExtension({
    detectedMime: mime,
    headerExt,
    contentType,
    originalFilename,
    detectionFilePathHint,
  });
  const id = buildSavedMediaId({ baseId: uuid, ext, originalFilename });
  await writeSavedMediaBuffer({
    subdir,
    id,
    buffer,
    assertCommitAllowed: options?.assertCommitAllowed,
  });
  return { id, path: path.join(dir, id), size: buffer.byteLength, contentType: mime };
}
