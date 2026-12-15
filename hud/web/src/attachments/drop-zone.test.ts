import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { connectDropZone } from "./drop-zone.ts";

let disconnect: () => void = () => {};
let posted: unknown[] = [];

beforeEach(() => {
  posted = [];
  vi.stubGlobal("webkit", { messageHandlers: { presentation: { postMessage: (message: unknown) => posted.push(message) } } });
});

afterEach(() => {
  disconnect();
  vi.unstubAllGlobals();
  document.body.replaceChildren();
  delete document.body.dataset.dragOpen;
});

/// The right panel spans x 1000–1440; the display's edge is beyond it.
function setUp(options: { accepting?: () => boolean } = {}) {
  const zone = document.createElement("section");
  const field = document.createElement("textarea");
  zone.append(field);
  document.body.append(zone);
  zone.getBoundingClientRect = () => ({ left: 1000, right: 1440, top: 12, bottom: 900 }) as DOMRect;
  const onFiles = vi.fn();
  const onText = vi.fn();
  disconnect = connectDropZone({
    zone,
    accepting: options.accepting ?? (() => true),
    textField: () => field,
    onFiles,
    onText,
  });
  return { zone, field, onFiles, onText };
}

function drag(
  type: "dragover" | "drop",
  target: Element,
  x: number,
  kinds: string[] = ["Files"],
  files: File[] = [],
  data: Record<string, string> = {},
) {
  const event = new Event(type, { bubbles: true, cancelable: true });
  const dataTransfer = { types: kinds, files, dropEffect: "", getData: (kind: string) => data[kind] ?? "" };
  Object.defineProperties(event, { clientX: { value: x }, clientY: { value: 400 }, dataTransfer: { value: dataTransfer } });
  target.dispatchEvent(event);
  return { prevented: event.defaultPrevented, dropEffect: dataTransfer.dropEffect };
}

const photo = new File(["png"], "photo.png", { type: "image/png" });

it("takes files over the right panel and refuses them everywhere else", () => {
  const { zone, onFiles } = setUp();

  expect(drag("dragover", zone, 1200)).toEqual({ prevented: true, dropEffect: "copy" });
  expect(zone.hasAttribute("data-attachment-drop-active")).toBe(true);
  expect(drag("dragover", document.body, 500)).toEqual({ prevented: true, dropEffect: "none" });
  expect(zone.hasAttribute("data-attachment-drop-active")).toBe(false);
  expect(posted).toEqual([
    { type: "drag-over-chat", over: true },
    { type: "drag-over-chat", over: false },
  ]);

  drag("drop", document.body, 500, ["Files"], [photo]);
  expect(onFiles).not.toHaveBeenCalled();
  drag("dragover", zone, 1200);
  drag("drop", zone, 1200, ["Files"], [photo]);
  expect(onFiles).toHaveBeenCalledWith([photo]);
});

it("counts the strip beyond the panel as the chat only while a drag that opened the panels lasts", () => {
  setUp();
  expect(drag("dragover", document.body, 1480).dropEffect).toBe("none");
  document.body.dataset.dragOpen = "true";
  expect(drag("dragover", document.body, 1480).dropEffect).toBe("copy");
});

it("takes a drop the page accepted although the shell has already ended the drag that opened it", () => {
  const { onFiles } = setUp();
  document.body.dataset.dragOpen = "true";
  drag("dragover", document.body, 1480);
  // The shell hears the drag end before the page has the drop, and closes the strip.
  document.body.dataset.dragOpen = "false";

  drag("drop", document.body, 1480, ["Files"], [photo]);

  expect(onFiles).toHaveBeenCalledWith([photo]);
});

it("lets text and links drop only into the text field", () => {
  const { field, zone } = setUp();
  expect(drag("dragover", field, 1100, ["text/plain"])).toEqual({ prevented: false, dropEffect: "" });
  expect(drag("dragover", zone, 1100, ["text/uri-list"])).toEqual({ prevented: true, dropEffect: "none" });
  expect(drag("drop", zone, 1100, ["text/plain"]).prevented).toBe(true);
  expect(drag("drop", field, 1100, ["text/plain"]).prevented).toBe(false);
});

it("takes no files while a dialog covers the HUD", () => {
  const { zone, onFiles } = setUp({ accepting: () => false });
  expect(drag("dragover", zone, 1200).dropEffect).toBe("none");
  drag("drop", zone, 1200, ["Files"], [photo]);
  expect(onFiles).not.toHaveBeenCalled();
});

it("takes text released at the bar as a paste while a drag that opened the panels goes on", () => {
  const { zone, onText } = setUp();
  document.body.dataset.dragOpen = "true";
  const text = { "text/plain": "Meet at three." };

  expect(drag("dragover", document.body, 1480, ["text/plain"], [], text)).toEqual({ prevented: true, dropEffect: "copy" });
  expect(zone.hasAttribute("data-attachment-drop-active")).toBe(false);
  expect(posted).toEqual([{ type: "drag-over-chat", over: true }]);

  // The shell may end the drag that opened the panels before the page has the drop.
  document.body.dataset.dragOpen = "false";
  drag("drop", document.body, 1480, ["text/plain"], [], text);
  expect(onText).toHaveBeenCalledWith("Meet at three.");
});

it("takes a link at the bar as its address", () => {
  const { onText } = setUp();
  document.body.dataset.dragOpen = "true";
  const link = { "text/uri-list": "# a page\r\nhttps://example.com/notes\r\n" };
  drag("dragover", document.body, 1480, ["text/uri-list"], [], link);
  drag("drop", document.body, 1480, ["text/uri-list"], [], link);
  expect(onText).toHaveBeenCalledWith("https://example.com/notes");
});

it("refuses text at the bar when no drag opened the panels, and on the panel beside the field", () => {
  const { zone, onText } = setUp();
  const text = { "text/plain": "words" };
  expect(drag("dragover", document.body, 1480, ["text/plain"], [], text).dropEffect).toBe("none");
  drag("drop", document.body, 1480, ["text/plain"], [], text);
  document.body.dataset.dragOpen = "true";
  expect(drag("dragover", zone, 1200, ["text/plain"], [], text).dropEffect).toBe("none");
  drag("drop", zone, 1200, ["text/plain"], [], text);
  expect(onText).not.toHaveBeenCalled();
  // Each drag reports afresh: neither release would be taken.
  expect(posted).toEqual([
    { type: "drag-over-chat", over: false },
    { type: "drag-over-chat", over: false },
  ]);
});

it("tells the shell that text released on the field is taken there", () => {
  const { field, zone, onText } = setUp();
  document.body.dataset.dragOpen = "true";
  expect(drag("dragover", field, 1100, ["text/plain"], [], { "text/plain": "words" }).prevented).toBe(false);
  expect(zone.hasAttribute("data-attachment-drop-active")).toBe(false);
  expect(posted).toEqual([{ type: "drag-over-chat", over: true }]);
  expect(drag("drop", field, 1100, ["text/plain"], [], { "text/plain": "words" }).prevented).toBe(false);
  expect(onText).not.toHaveBeenCalled();
});

it("takes a text over 1,000 characters dropped on the field as a paste, and leaves a shorter one to the field", () => {
  const { field, onText } = setUp();
  const short = { "text/plain": "x".repeat(1000) };
  const long = { "text/plain": "x".repeat(1001) };

  expect(drag("drop", field, 1100, ["text/plain"], [], short).prevented).toBe(false);
  expect(onText).not.toHaveBeenCalled();

  expect(drag("drop", field, 1100, ["text/plain"], [], long).prevented).toBe(true);
  expect(onText).toHaveBeenCalledWith(long["text/plain"]);
});

it("leaves a long text dropped on the field alone while a dialog covers the HUD", () => {
  const { field, onText } = setUp({ accepting: () => false });
  drag("drop", field, 1100, ["text/plain"], [], { "text/plain": "x".repeat(1001) });
  expect(onText).not.toHaveBeenCalled();
});
