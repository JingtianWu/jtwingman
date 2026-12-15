import { beforeEach, expect, it, vi } from "vitest";
import { showToast } from "../lib/toast.ts";
import { getAttachmentDataUrl, readTextFromDataUrl } from "./attachment-payload-store.ts";
import { AttachmentReadLifecycle } from "./attachment-reads.ts";
import type { ComposerAttachment } from "./attachment-types.ts";
import { handleAttachmentPaste, type AttachmentControlsProps } from "./composer-attachments.ts";

vi.mock("../lib/toast.ts", () => ({ showToast: vi.fn() }));

beforeEach(() => vi.mocked(showToast).mockClear());

function composer() {
  let attachments: ComposerAttachment[] = [];
  const props: AttachmentControlsProps = {
    attachmentLimits: { maxFiles: 20, maxFileBytes: 50 * 1024 * 1024, maxImageBytes: 10 * 1024 * 1024 },
    attachmentReads: new AttachmentReadLifecycle(() => {}),
    getAttachments: () => attachments,
    onAttachmentsChange: (next) => {
      attachments = next;
    },
  };
  const paste = (clipboard: { files?: File[]; items?: { kind: string; getAsFile: () => File | null }[]; text?: string }) => {
    const event = {
      clipboardData: {
        files: clipboard.files ?? [],
        items: clipboard.items ?? [],
        getData: (type: string) => (type === "text/plain" ? (clipboard.text ?? "") : ""),
      },
      preventDefault: vi.fn(),
    };
    handleAttachmentPaste(event as unknown as ClipboardEvent, props);
    return event.preventDefault;
  };
  return { paste, attachments: () => attachments };
}

it("attaches every file on the clipboard, whatever its type", async () => {
  const { paste, attachments } = composer();
  const prevented = paste({
    files: [
      new File(["%PDF-1.7"], "report.pdf", { type: "application/pdf" }),
      new File(["PK"], "bundle.zip", { type: "application/zip" }),
    ],
    text: "/Users/me/report.pdf",
  });

  expect(prevented).toHaveBeenCalled();
  await vi.waitFor(() => expect(attachments().map((attachment) => attachment.fileName)).toEqual(["report.pdf", "bundle.zip"]));
});

it("attaches a screenshot that arrives as a clipboard item", async () => {
  const { paste, attachments } = composer();
  paste({ items: [{ kind: "file", getAsFile: () => new File(["png"], "image.png", { type: "image/png" }) }] });
  await vi.waitFor(() => expect(attachments().map((attachment) => attachment.mimeType)).toEqual(["image/png"]));
});

it("attaches an image copied as a data URL", () => {
  const { paste, attachments } = composer();
  const prevented = paste({ text: "data:image/png;base64,iVBORw0KGgo=" });
  expect(prevented).toHaveBeenCalled();
  expect(attachments()).toMatchObject([{ fileName: "pasted-image.png", mimeType: "image/png", origin: "file" }]);
});

it("turns a paste longer than 1,000 characters into a text of its own", () => {
  const { paste, attachments } = composer();
  expect(paste({ text: "x".repeat(1_000) })).not.toHaveBeenCalled();
  expect(attachments()).toEqual([]);

  const long = "y".repeat(1_001);
  expect(paste({ text: long })).toHaveBeenCalled();
  paste({ text: `${long}z` });

  expect(attachments().map((attachment) => [attachment.fileName, attachment.mimeType, attachment.origin])).toEqual([
    ["pasted-text.txt", "text/plain", "paste"],
    ["pasted-text-2.txt", "text/plain", "paste"],
  ]);
  expect(readTextFromDataUrl(getAttachmentDataUrl(attachments()[0]!)!)).toBe(long);
});
