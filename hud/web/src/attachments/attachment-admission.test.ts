import { beforeEach, expect, it, vi } from "vitest";
import { showToast } from "../lib/toast.ts";
import { admitAttachmentFiles } from "./attachment-admission.ts";
import type { ComposerAttachment } from "./attachment-types.ts";

vi.mock("../lib/toast.ts", () => ({ showToast: vi.fn() }));

const MB = 1024 * 1024;
const limits = { maxFiles: 20, maxFileBytes: 50 * MB, maxImageBytes: 10 * MB };

function file(name: string, size: number, type: string): File {
  const made = new File(["x"], name, { type });
  Object.defineProperty(made, "size", { value: size });
  return made;
}

function attached(name: string, size: number, type: string): ComposerAttachment {
  return { id: name, origin: "file", mimeType: type, fileName: name, sizeBytes: size };
}

const messages = () => vi.mocked(showToast).mock.calls.map(([options]) => options.message);

beforeEach(() => vi.mocked(showToast).mockClear());

it("refuses empty files and files over the backend's limits, and names them", () => {
  const admitted = admitAttachmentFiles(
    [
      file("empty.txt", 0, "text/plain"),
      file("photo.png", 10 * MB + 1, "image/png"),
      file("largest.png", 10 * MB, "image/png"),
      file("clip.mp4", 50 * MB + 1, "video/mp4"),
      file("archive.zip", 20 * MB, "application/zip"),
    ],
    limits,
  );

  expect(admitted.map((admittedFile) => admittedFile.name)).toEqual(["largest.png", "archive.zip"]);
  expect(messages()).toEqual(["Could not attach: empty.txt", "Too large to send: photo.png, clip.mp4"]);
});

it("skips a file whose name, size and type match one already attached or chosen with it", () => {
  const admitted = admitAttachmentFiles(
    [
      file("table.csv", 28, "text/csv"),
      file("table.csv", 29, "text/csv"),
      file("notes.md", 84, "text/markdown"),
      file("notes.md", 84, "text/markdown"),
    ],
    limits,
    [attached("table.csv", 28, "text/csv")],
  );

  expect(admitted.map((admittedFile) => `${admittedFile.name} ${admittedFile.size}`)).toEqual([
    "table.csv 29",
    "notes.md 84",
  ]);
  expect(messages()).toEqual(["Skipped duplicate file(s): table.csv, notes.md"]);
});

it("keeps a message to 20 files", () => {
  const already = Array.from({ length: 18 }, (_, index) => attached(`f${index}.txt`, 1, "text/plain"));
  const admitted = admitAttachmentFiles(
    [file("x.txt", 1, "text/plain"), file("y.txt", 1, "text/plain"), file("z.txt", 1, "text/plain")],
    limits,
    already,
  );

  expect(admitted.map((admittedFile) => admittedFile.name)).toEqual(["x.txt", "y.txt"]);
  expect(messages()).toEqual(["File limit reached: 20 files"]);
});
