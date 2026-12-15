import { render } from "lit";
import { afterEach, expect, it, vi } from "vitest";
import { renderMessageFiles, renderMessageImages, renderMessageVideoPreviews, type ShownFile } from "./sent-attachments.ts";

afterEach(() => document.body.replaceChildren());

const file = (name: string, mimeType: string, extra: Partial<ShownFile> = {}): ShownFile => ({
  name,
  mimeType,
  path: `/data/a1/${name}`,
  pastedText: false,
  ...extra,
});

it("shows each sent file as a card with its type's icon, name and type", () => {
  const host = document.body.appendChild(document.createElement("div"));
  render(renderMessageFiles([file("report.pdf", "application/pdf"), file("table.csv", "text/csv")]), host);

  const cards = [...host.querySelectorAll<HTMLElement>(".chat-assistant-attachment-card")];
  expect(cards.map((card) => card.querySelector(".chat-assistant-attachment-card__title")?.textContent)).toEqual([
    "report.pdf",
    "table.csv",
  ]);
  expect(cards.map((card) => card.querySelector(".chat-assistant-attachment-card__meta")?.textContent)).toEqual(["PDF", "CSV"]);
  const icons = cards.map((card) => card.querySelector<HTMLElement>(".chat-attachment-file-icon")!);
  expect(icons.map((icon) => icon.dataset.family)).toEqual(["pdf", "spreadsheet"]);
  expect(icons[0]!.style.getPropertyValue("--chat-file-icon-overlay")).toContain("file-icons/overlays/pdf.svg");
  expect(icons[0]!.style.getPropertyValue("--chat-file-icon-accent")).not.toBe(
    icons[1]!.style.getPropertyValue("--chat-file-icon-accent"),
  );
  expect(host.querySelector("button:not(.chat-attachment-file__open)")).toBeNull();
});

it("states a file that could not be read on its card and dims its icon", () => {
  const host = document.body.appendChild(document.createElement("div"));
  render(renderMessageFiles([file("broken.pdf", "application/pdf", { failure: "Couldn't be read" })]), host);

  expect(host.querySelector(".chat-assistant-attachment-card__meta")?.textContent).toBe("Couldn't be read");
  expect(host.querySelector(".chat-attachment-file-icon--unavailable")).not.toBeNull();
});

it("opens a sent file with a click on its card", () => {
  const host = document.body.appendChild(document.createElement("div"));
  const onOpen = vi.fn();
  render(renderMessageFiles([file("report.pdf", "application/pdf")], onOpen), host);

  host.querySelector<HTMLButtonElement>(".chat-attachment-file__open")!.click();

  expect(onOpen).toHaveBeenCalledWith(expect.objectContaining({ name: "report.pdf" }));
});

it("lays out a video among the pictures, two pictures and a video as a three-tile grid", () => {
  const host = document.body.appendChild(document.createElement("div"));
  const onOpen = vi.fn();
  const files = [file("clip.mp4", "video/mp4"), file("notes.txt", "text/plain")];
  render(
    [
      renderMessageImages(
        [
          { src: "blob:one", name: "one.png" },
          { src: "blob:two", name: "two.png" },
        ],
        undefined,
        renderMessageVideoPreviews(files, onOpen),
      ),
      renderMessageFiles(files, onOpen),
    ],
    host,
  );

  const grid = host.querySelector(".chat-message-images")!;
  expect(grid.classList.contains("chat-message-images--gallery")).toBe(true);
  expect(grid.classList.contains("chat-message-images--two-column")).toBe(false);
  expect(grid.children).toHaveLength(3);
  expect(grid.lastElementChild!.classList.contains("chat-video-preview")).toBe(true);
  expect([...host.querySelectorAll(".chat-assistant-attachments .chat-assistant-attachment-card__title")].map((title) => title.textContent)).toEqual([
    "notes.txt",
  ]);

  grid.lastElementChild!.querySelector<HTMLButtonElement>("button")!.click();
  expect(onOpen).toHaveBeenCalledWith(expect.objectContaining({ name: "clip.mp4" }));
});
