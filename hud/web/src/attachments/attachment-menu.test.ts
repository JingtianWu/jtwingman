import { afterEach, expect, it, vi } from "vitest";
import "../lib/toast.ts";
import { attachmentMenuActions } from "./attachment-menu.ts";
import type { AttachmentTarget, ShownFile } from "./sent-attachments.ts";

afterEach(() => {
  vi.unstubAllGlobals();
  document.body.replaceChildren();
});

const stored = { src: "jt-attachment://file/data/a1/photo.png", name: "photo.png", path: "/data/a1/photo.png" };

function file(overrides: Partial<ShownFile> = {}): AttachmentTarget {
  return {
    kind: "file",
    file: { name: "notes.md", mimeType: "text/markdown", path: "/data/a2/notes.md", pastedText: false, ...overrides },
  };
}

const labels = (target: AttachmentTarget) => attachmentMenuActions(target).map((action) => action.label);

it("offers Preview, Open, Show in Finder and Copy, with no Preview inside the viewer", () => {
  expect(labels({ kind: "image", images: [stored], index: 0 })).toEqual(["Preview", "Open", "Show in Finder", "Copy"]);
  expect(labels({ kind: "image", images: [stored], index: 0, inViewer: true })).toEqual([
    "Open",
    "Show in Finder",
    "Copy",
  ]);
  expect(labels(file())).toEqual(["Preview", "Open", "Show in Finder", "Copy"]);
});

it("offers what a picture not stored yet allows, and nothing for a file not stored yet", () => {
  expect(labels({ kind: "image", images: [{ src: "blob:local", name: "photo.png" }], index: 0 })).toEqual([
    "Preview",
    "Copy",
  ]);
  expect(labels(file({ path: undefined, localId: "att-1" }))).toEqual([]);
});

it("asks the shell to open, reveal or copy the stored file itself", () => {
  const sent: unknown[] = [];
  vi.stubGlobal("webkit", {
    messageHandlers: {
      attachment: {
        postMessage: async (message: unknown) => {
          sent.push(message);
          return { ok: true };
        },
      },
    },
  });
  const actions = attachmentMenuActions(file());
  for (const label of ["Open", "Show in Finder", "Copy"]) {
    actions.find((action) => action.label === label)!.run();
  }
  expect(sent).toEqual([
    { type: "open", path: "/data/a2/notes.md" },
    { type: "reveal", path: "/data/a2/notes.md" },
    { type: "copy", path: "/data/a2/notes.md" },
  ]);
});

it("copies a pasted text as its text", async () => {
  const sent: unknown[] = [];
  const written: string[] = [];
  vi.stubGlobal("webkit", { messageHandlers: { attachment: { postMessage: (message: unknown) => sent.push(message) } } });
  vi.stubGlobal("fetch", vi.fn(async () => new Response("Release checklist.\n1. Verify")));
  vi.stubGlobal("navigator", { clipboard: { writeText: async (text: string) => void written.push(text) } });

  const copy = attachmentMenuActions(file({ name: "pasted-text.txt", mimeType: "text/plain", path: "/data/a3/pasted-text.txt", pastedText: true }))
    .find((action) => action.label === "Copy")!;
  copy.run();

  await vi.waitFor(() => expect(written).toEqual(["Release checklist.\n1. Verify"]));
  expect(fetch).toHaveBeenCalledWith("jt-attachment://file/data/a3/pasted-text.txt");
  expect(sent).toEqual([]);
});

it("copies a file silently, and says so only when the shell could not", async () => {
  document.body.append(document.createElement("jt-toast-host"));
  let reply: unknown = { ok: true };
  vi.stubGlobal("webkit", { messageHandlers: { attachment: { postMessage: async () => reply } } });
  const copy = () => attachmentMenuActions(file()).find((action) => action.label === "Copy")!.run();

  copy();
  await new Promise((resolve) => setTimeout(resolve, 0));
  expect(document.querySelector(".app-toast__message")).toBeNull();

  reply = { ok: false, error: "Could not copy the file" };
  copy();
  await vi.waitFor(() => expect(document.querySelector(".app-toast__message")?.textContent).toBe("Copy failed"));
});
