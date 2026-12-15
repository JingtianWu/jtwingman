import { expect, it } from "vitest";
import type { UserInput } from "../protocol/v2/UserInput";
import { parseStoredMessage, storedFileUrl } from "./stored-attachments.ts";

// A recorded message as the backend writes it: the typed text, then each attachment as a picture
// or as a `<file>` block whose placeholder names the file, a scanned PDF's page images after it.
function typed(text: string): UserInput {
  return { type: "text", text, text_elements: [] };
}

function block(name: string, text: string): UserInput {
  return {
    type: "text",
    text,
    text_elements: [
      { byteRange: { start: 0, end: new TextEncoder().encode(text).length }, placeholder: `[File: ${name}]` },
    ],
  };
}

function picture(path: string): UserInput {
  return { type: "localImage", path };
}

it("rebuilds a message's typed text, pictures and files from its record", () => {
  const message = parseStoredMessage([
    typed("What is in these?"),
    picture("/data/attachments/t1/a1/photo.png"),
    picture("/data/attachments/t1/a2/IMG_0001.heic.jpg"),
    block(
      'Q&A "draft".md',
      '<file name="Q&amp;A &quot;draft&quot;.md" mime="text/markdown" path="/data/attachments/t1/a3/Q&amp;A &quot;draft&quot;.md">\n# Q&A\n</file>',
    ),
    block(
      "scan.pdf",
      '<file name="scan.pdf" mime="application/pdf" path="/data/attachments/t1/a4/scan.pdf">\n[PDF content rendered to images]\n</file>',
    ),
    picture("/data/attachments/t1/a4/scan.pdf.page-1.png"),
    picture("/data/attachments/t1/a4/scan.pdf.page-2.png"),
    block(
      "letter.docx",
      '<file name="letter.docx" mime="application/vnd.openxmlformats-officedocument.wordprocessingml.document" path="/data/attachments/t1/a5/letter.docx" full-text="/data/attachments/t1/a5/letter.docx.txt">\nDear team\n</file>',
    ),
    block(
      "pasted-text.txt",
      '<file name="pasted-text.txt" mime="text/plain" path="/data/attachments/t1/a6/pasted-text.txt">\nLong paste\n</file>',
    ),
  ]);

  expect(message.text).toBe("What is in these?");
  // A HEIC photo shows as its JPEG copy under the photo's name; a scanned PDF's pages are JT's own.
  expect(message.images).toEqual([
    { path: "/data/attachments/t1/a1/photo.png", name: "photo.png" },
    { path: "/data/attachments/t1/a2/IMG_0001.heic.jpg", name: "IMG_0001.heic" },
  ]);
  expect(message.files).toEqual([
    {
      name: 'Q&A "draft".md',
      mimeType: "text/markdown",
      path: '/data/attachments/t1/a3/Q&A "draft".md',
      fullTextPath: null,
      failure: null,
      pastedText: false,
    },
    {
      name: "scan.pdf",
      mimeType: "application/pdf",
      path: "/data/attachments/t1/a4/scan.pdf",
      fullTextPath: null,
      failure: null,
      pastedText: false,
    },
    {
      name: "letter.docx",
      mimeType: "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
      path: "/data/attachments/t1/a5/letter.docx",
      fullTextPath: "/data/attachments/t1/a5/letter.docx.txt",
      failure: null,
      pastedText: false,
    },
    {
      name: "pasted-text.txt",
      mimeType: "text/plain",
      path: "/data/attachments/t1/a6/pasted-text.txt",
      fullTextPath: null,
      failure: null,
      pastedText: true,
    },
  ]);
});

it("states on a file's card that JT could not read or analyze it", () => {
  const message = parseStoredMessage([
    block("broken.pdf", '<file name="broken.pdf" mime="application/pdf" path="/data/b/broken.pdf">\n[Attachment could not be read]\n</file>'),
    block("memo.m4a", '<file name="memo.m4a" mime="audio/m4a" path="/data/b/memo.m4a">\n[Audio attachment could not be analyzed]\n</file>'),
  ]);

  expect(message.files.map((file) => [file.name, file.failure])).toEqual([
    ["broken.pdf", "Couldn't be read"],
    ["memo.m4a", "Couldn't be analyzed"],
  ]);
  expect(message.text).toBe("");
});

it("keeps typed text that only looks like a file block", () => {
  const text = '<file name="x" path="/tmp/x">\nnot an attachment\n</file>';
  expect(parseStoredMessage([typed(text)])).toEqual({ text, images: [], files: [] });
});

it("asks the shell for a stored file by its path", () => {
  expect(storedFileUrl("/data/attachments/t1/a1/My photo #1.png")).toBe(
    "jt-attachment://file/data/attachments/t1/a1/My%20photo%20%231.png",
  );
});
