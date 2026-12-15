import { render } from "lit";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { renderCollapseArrow } from "./components/collapse-arrow";
import { showConfirmDialog } from "./lib/confirm-dialog";
import { showInputDialog } from "./lib/input-dialog";
import { showToast } from "./lib/toast";
import { connectPresentation, type PresentationMessage } from "./presentation";

let sent: PresentationMessage[] = [];
let left: HTMLElement;
let right: HTMLElement;
let disconnect: () => void;
let frames: Map<number, FrameRequestCallback>;

async function nextFrame() {
  await Promise.resolve();
  const due = [...frames.values()];
  frames.clear();
  for (const callback of due) callback(0);
  await Promise.resolve();
}

/// A running CSS animation: its name, timing and how far in it is, settled when the fade ends.
class FakeCSSAnimation {
  readonly finished: Promise<FakeCSSAnimation>;
  finish!: () => void;

  constructor(
    readonly animationName: string,
    target: Element,
    duration: number,
    readonly currentTime: number,
  ) {
    this.effect = { target, getComputedTiming: () => ({ duration, endTime: duration }) };
    this.finished = new Promise((resolve) => (this.finish = () => resolve(this)));
  }

  readonly effect: { target: Element; getComputedTiming: () => { duration: number; endTime: number } };
}

let running = new Map<Element, { name: string; animations: FakeCSSAnimation[] }>();

/// Finishes a dialog's fades, as the browser does when they end.
async function endFades(dialog: Element) {
  running.get(dialog)?.animations.forEach((animation) => animation.finish());
  running.delete(dialog);
  await Promise.resolve();
  await Promise.resolve();
}

beforeEach(() => {
  sent = [];
  frames = new Map();
  let frameId = 0;
  vi.stubGlobal("requestAnimationFrame", (callback: FrameRequestCallback) => {
    frames.set(++frameId, callback);
    return frameId;
  });
  vi.stubGlobal("cancelAnimationFrame", (id: number) => frames.delete(id));
  vi.stubGlobal("webkit", {
    messageHandlers: { presentation: { postMessage: (message: PresentationMessage) => sent.push(message) } },
  });
  // The test document has no top layer, hit testing, animations or stylesheets. A dialog's dim
  // fades in over 150ms and out over 200ms, and the page is 30ms into each fade. As in WebKit,
  // only a subtree query lists the backdrop's fade beside the dialog's own, which runs longer.
  HTMLDialogElement.prototype.showModal = function () {
    this.open = true;
  };
  HTMLDialogElement.prototype.close = function () {
    this.open = false;
  };
  const fades: Record<string, number> = { show: 150, hide: 200 };
  const fading = (element: Element) => Object.keys(fades).find((name) => element.classList.contains(name));
  running = new Map();
  vi.stubGlobal("CSSAnimation", FakeCSSAnimation);
  Element.prototype.getAnimations = function (options?: GetAnimationsOptions) {
    const name = fading(this);
    if (!name) return [];
    let fade = running.get(this);
    if (fade?.name !== name) {
      fade = {
        name,
        animations: [
          new FakeCSSAnimation(`${name}-dialog`, this, 1000, 0),
          new FakeCSSAnimation(`${name}-backdrop`, this, fades[name], 30),
        ],
      };
      running.set(this, fade);
    }
    const [dialog, backdrop] = fade.animations;
    return (options?.subtree ? [dialog, backdrop] : [dialog]) as unknown as Animation[];
  };
  const computed = window.getComputedStyle;
  vi.spyOn(window, "getComputedStyle").mockImplementation((element, pseudo) => {
    if (!(element instanceof HTMLDialogElement) || pseudo !== "::backdrop") return computed(element, pseudo);
    const name = fading(element);
    return {
      backgroundColor: "rgba(51, 0, 255, 0.45)",
      animationName: name ? `${name}-backdrop` : "none",
    } as CSSStyleDeclaration;
  });
  left = document.createElement("jt-left-panel");
  right = document.createElement("jt-right-panel");
  document.body.append(left, right, document.createElement("jt-toast-host"));
  disconnect = connectPresentation(left, right);
  window.hudPresentation.receive({ panelsOpen: true });
});

afterEach(() => {
  disconnect();
  document.body.replaceChildren();
  Reflect.deleteProperty(HTMLDialogElement.prototype, "showModal");
  Reflect.deleteProperty(HTMLDialogElement.prototype, "close");
  Reflect.deleteProperty(Element.prototype, "getAnimations");
  Reflect.deleteProperty(document, "elementFromPoint");
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

it("counts any point the page draws as JT's and the bare page as the apps beneath", () => {
  const hit = vi.fn<(x: number, y: number) => Element | null>();
  document.elementFromPoint = hit;
  const row = document.createElement("div");
  left.append(row);
  hit.mockReturnValue(row);
  expect(window.hudHitTest(20, 300)).toBe(true);
  hit.mockReturnValue(document.body);
  expect(window.hudHitTest(700, 300)).toBe(false);
  hit.mockReturnValue(document.documentElement);
  expect(window.hudHitTest(700, 300)).toBe(false);
  hit.mockReturnValue(null);
  expect(window.hudHitTest(-5, -5)).toBe(false);
});

it("tells the shell on a dialog's first frame how far into its fade the page is and its dim colour, and cancels it when the HUD collapses", async () => {
  const opened = { type: "modal", open: true, seconds: 0.15, elapsed: 0.03, dim: [0.2, 0, 1, 0.45] };
  const confirmed = showConfirmDialog({ message: "Delete?" });
  const dialog = document.querySelector("dialog")!;
  expect(dialog.open).toBe(true);
  expect(sent).toEqual([]);
  await nextFrame();
  expect(sent).toEqual([opened]);
  await endFades(dialog);

  window.hudPresentation.receive({ panelsOpen: true });
  expect(document.querySelector("dialog")).not.toBeNull();

  window.hudPresentation.receive({ panelsOpen: false });
  await expect(confirmed).resolves.toBe(false);
  expect(sent).toEqual([opened, { type: "modal", open: false, seconds: 0, elapsed: 0 }]);
  expect(document.querySelector("dialog")).toBeNull();
});

it("refreshes the shell once per frame when a menu disappears under a stationary pointer", async () => {
  const menu = document.createElement("div");
  document.body.append(menu);
  document.elementFromPoint = () => menu.isConnected ? menu : document.body;
  expect(window.hudHitTest(700, 300)).toBe(true);
  await nextFrame();
  expect(sent).toEqual([]);

  menu.remove();
  left.append(document.createElement("span"));
  await Promise.resolve();
  expect(frames.size).toBe(1);
  await nextFrame();
  expect(sent).toEqual([{ type: "layout" }]);
  expect(window.hudHitTest(700, 300)).toBe(false);

  left.append(document.createElement("span"));
  await nextFrame();
  expect(sent).toEqual([{ type: "layout" }]);

  document.body.append(menu);
  await Promise.resolve();
  disconnect();
  expect(frames.size).toBe(0);
  document.body.append(document.createElement("div"));
  await nextFrame();
  expect(sent).toEqual([{ type: "layout" }]);
});

it("fades a pending rename's dim in again when the HUD reopens and out when it is dismissed", async () => {
  let finishSubmit!: (message: string | null) => void;
  const renamed = showInputDialog({
    title: "Rename",
    defaultValue: "Original",
    submit: () => new Promise((resolve) => { finishSubmit = resolve; }),
  });
  const dialog = document.querySelector("dialog")!;
  await nextFrame();
  await endFades(dialog);
  dialog.querySelector<HTMLFormElement>("form")!.requestSubmit();

  window.hudPresentation.receive({ panelsOpen: false });
  expect(dialog.isConnected).toBe(true);
  expect(sent.at(-1)).toEqual({ type: "modal", open: false, seconds: 0, elapsed: 0 });

  window.hudPresentation.receive({ panelsOpen: true });
  await nextFrame();
  expect(sent.at(-1)).toEqual({ type: "modal", open: true, seconds: 0.15, elapsed: 0.03, dim: [0.2, 0, 1, 0.45] });
  await endFades(dialog);

  finishSubmit("Rename failed");
  await Promise.resolve();
  expect(dialog.querySelector('[role="alert"]')?.textContent).toBe("Rename failed");
  dialog.querySelector<HTMLButtonElement>(".btn:not(.primary)")!.click();
  await expect(renamed).resolves.toBeNull();
  await nextFrame();
  expect(sent.at(-1)).toEqual({ type: "modal", open: false, seconds: 0.2, elapsed: 0.03 });
  expect(dialog.isConnected).toBe(true);
  await endFades(dialog);
  await Promise.resolve();
  expect(dialog.isConnected).toBe(false);
});

it("shows a toast above an open dialog and keeps it after the dialog closes", async () => {
  const confirmed = showConfirmDialog({ message: "Delete?" });
  const dialog = document.querySelector("dialog")!;
  showToast({ message: "Saved" });
  const host = document.querySelector("jt-toast-host")!;
  expect(host.parentElement).toBe(dialog);

  dialog.querySelector<HTMLButtonElement>(".btn:not(.primary)")!.click();
  await expect(confirmed).resolves.toBe(false);
  expect(dialog.isConnected).toBe(true);
  await nextFrame();
  await endFades(dialog);
  await Promise.resolve();
  expect(document.querySelector("dialog")).toBeNull();
  expect(host.parentElement).toBe(document.body);
  await vi.waitFor(() => expect(host.querySelector(".app-toast__message")?.textContent).toBe("Saved"));
});

it("collapses the HUD from either panel's arrow", () => {
  render(renderCollapseArrow("left"), left);
  render(renderCollapseArrow("right"), right);
  left.querySelector<HTMLButtonElement>(".collapse-arrow")!.click();
  right.querySelector<HTMLButtonElement>(".collapse-arrow")!.click();
  expect(sent).toEqual([{ type: "collapse" }, { type: "collapse" }]);
});
