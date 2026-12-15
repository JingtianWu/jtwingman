// Files can be dropped only on the right panel, where the chat is, and text or a link only into the
// text field, where a long text becomes a text of its own as a long paste does. While a drag that
// opened the panels from the bar goes on, the strip between that panel and the display's edge
// counts as the chat too, since the pointer is still at the bar: a file released there is attached,
// and text or a link joins the text field as a paste does. Anywhere else a drop is refused. The
// shell learns whether a release would be taken, and when a drag starts and ends in the page.
import type { PresentationMessage } from "../presentation.ts";
import { isFileDrag, LARGE_PASTE_TEXT_THRESHOLD } from "./composer-attachments.ts";

/** Text or a link, which the text field takes. */
function isTextDrag(dataTransfer: DataTransfer | null): boolean {
  const types = Array.from(dataTransfer?.types ?? []);
  return types.includes("text/plain") || types.includes("text/uri-list");
}

/** What a dropped text or link reads: its plain text, or else its links, one per line. */
function droppedText(dataTransfer: DataTransfer | null): string {
  const text = dataTransfer?.getData("text/plain") ?? "";
  if (text) {
    return text;
  }
  return (dataTransfer?.getData("text/uri-list") ?? "")
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter((line) => line !== "" && !line.startsWith("#"))
    .join("\n");
}

export function connectDropZone(options: {
  /** The panel that takes files. */
  zone: HTMLElement;
  /** Whether anything can be taken now; not while a dialog covers the HUD. */
  accepting: () => boolean;
  /** The one field text and links may be dropped into. */
  textField: () => HTMLElement | null;
  onFiles: (files: File[]) => void;
  /**
   * Text or a link released at the bar, or a long text dropped on the field; it joins the draft as a
   * paste does.
   */
  onText: (text: string) => void;
}): () => void {
  const listeners = new AbortController();
  const signal = listeners.signal;
  const post = (message: PresentationMessage) => window.webkit.messageHandlers.presentation.postMessage(message);
  let overChat: boolean | null = null;
  // What the last dragover took. A drop arrives only after one accepted, and by then the shell may
  // already have ended the drag that opened the panels.
  let taken: "file" | "text" | null = null;
  // Entries into the panel minus exits, as nested elements report both.
  let depth = 0;

  /** Tells the shell whether a release would be taken; a file also veils the panel. */
  const report = (over: boolean, veil: boolean) => {
    options.zone.toggleAttribute("data-attachment-drop-active", over && veil);
    if (over !== overChat) {
      overChat = over;
      post({ type: "drag-over-chat", over });
    }
  };

  const reset = () => {
    options.zone.removeAttribute("data-attachment-drop-active");
    depth = 0;
    overChat = null;
    taken = null;
  };

  /** Over the panel, or over the strip beyond it while a drag that opened the panels goes on. */
  const where = (event: DragEvent): "panel" | "bar" | null => {
    if (!options.accepting()) {
      return null;
    }
    const rect = options.zone.getBoundingClientRect();
    if (event.clientY < rect.top || event.clientY > rect.bottom) {
      return null;
    }
    if (event.clientX >= rect.left && event.clientX <= rect.right) {
      return "panel";
    }
    return document.body.dataset.dragOpen === "true" && event.clientX > rect.right ? "bar" : null;
  };

  const isTextField = (event: DragEvent) => {
    const field = options.textField();
    return field !== null && event.target instanceof Node && field.contains(event.target);
  };

  document.addEventListener(
    "dragover",
    (event) => {
      const dataTransfer = event.dataTransfer;
      if (isFileDrag(dataTransfer)) {
        event.preventDefault();
        taken = where(event) === null ? null : "file";
        if (dataTransfer) {
          dataTransfer.dropEffect = taken ? "copy" : "none";
        }
        report(taken !== null, true);
        return;
      }
      if (isTextDrag(dataTransfer) && options.accepting()) {
        if (isTextField(event)) {
          // The field takes it itself, where the pointer is.
          taken = null;
          report(true, false);
          return;
        }
        if (where(event) === "bar") {
          event.preventDefault();
          taken = "text";
          if (dataTransfer) {
            dataTransfer.dropEffect = "copy";
          }
          report(true, false);
          return;
        }
      }
      taken = null;
      if (!isTextField(event)) {
        event.preventDefault();
        if (dataTransfer) {
          dataTransfer.dropEffect = "none";
        }
      }
      report(false, false);
    },
    { signal },
  );

  document.addEventListener(
    "drop",
    (event) => {
      const dataTransfer = event.dataTransfer;
      const took = taken;
      // The shell decides at the release whether the HUD stays open; what it last heard holds, and
      // the next drag reports afresh.
      reset();
      if (isFileDrag(dataTransfer)) {
        event.preventDefault();
        if (took === "file" && options.accepting()) {
          options.onFiles([...(dataTransfer?.files ?? [])]);
        }
        return;
      }
      if (took === "text" && options.accepting()) {
        event.preventDefault();
        const text = droppedText(dataTransfer);
        if (text) {
          options.onText(text);
        }
        return;
      }
      if (isTextField(event)) {
        // The field inserts a text where the pointer is; a long one becomes a text of its own.
        const text = droppedText(dataTransfer);
        if (options.accepting() && text.length > LARGE_PASTE_TEXT_THRESHOLD) {
          event.preventDefault();
          options.onText(text);
        }
        return;
      }
      event.preventDefault();
    },
    { signal },
  );

  options.zone.addEventListener(
    "dragenter",
    (event) => {
      if (isFileDrag(event.dataTransfer)) {
        depth += 1;
      }
    },
    { signal },
  );
  options.zone.addEventListener(
    "dragleave",
    (event) => {
      if (!isFileDrag(event.dataTransfer)) {
        return;
      }
      depth = Math.max(0, depth - 1);
      if (depth === 0) {
        // Out of the panel: the next move over the page says where it went.
        report(false, true);
      }
    },
    { signal },
  );

  // A drag that starts in the page: the whole window takes it until it ends.
  document.addEventListener("dragstart", () => post({ type: "drag", active: true }), { signal });
  document.addEventListener(
    "dragend",
    () => {
      reset();
      post({ type: "drag", active: false });
    },
    { signal },
  );

  return () => listeners.abort();
}
