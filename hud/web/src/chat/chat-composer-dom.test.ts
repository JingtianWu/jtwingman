import { afterEach, describe, expect, it } from "vitest";
import { disconnectTextareaOverflowObserver, observeTextareaOverflow } from "./chat-composer-dom.ts";

function overflowingDraft(): HTMLTextAreaElement {
  const textarea = document.createElement("textarea");
  // A capped composer scrolled into the middle of a long draft.
  Object.defineProperty(textarea, "clientHeight", { configurable: true, value: 150 });
  Object.defineProperty(textarea, "scrollHeight", { configurable: true, value: 400 });
  textarea.scrollTop = 100;
  document.body.append(textarea);
  observeTextareaOverflow(textarea);
  return textarea;
}

function fades(textarea: HTMLTextAreaElement): [boolean, boolean] {
  return [
    textarea.hasAttribute("data-scroll-fade-top"),
    textarea.hasAttribute("data-scroll-fade-bottom"),
  ];
}

describe("composer scroll fades", () => {
  afterEach(() => {
    for (const textarea of document.querySelectorAll("textarea")) {
      disconnectTextareaOverflowObserver(textarea);
      textarea.remove();
    }
  });

  it("fades both edges of a draft scrolled into its middle", () => {
    expect(fades(overflowingDraft())).toEqual([true, true]);
  });

  it("keeps the caret line unfaded while moving through the draft by keyboard", () => {
    const textarea = overflowingDraft();
    for (const key of ["ArrowUp", "ArrowDown", "PageUp", "PageDown", "Home", "End"]) {
      textarea.dispatchEvent(new KeyboardEvent("keydown", { key }));
      expect(fades(textarea), key).toEqual([false, false]);
    }
  });

  it("restores the fades when the pointer browses the draft", () => {
    const textarea = overflowingDraft();
    textarea.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown" }));
    textarea.dispatchEvent(new Event("wheel"));
    expect(fades(textarea)).toEqual([true, true]);
  });

  it("ignores keys that do not move the caret", () => {
    const textarea = overflowingDraft();
    textarea.dispatchEvent(new KeyboardEvent("keydown", { key: "a" }));
    expect(fades(textarea)).toEqual([true, true]);
  });
});
