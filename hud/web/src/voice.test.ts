import { afterEach, expect, it, vi } from "vitest";
import "./components/jt-left-panel";
import "./components/jt-right-panel";
import type { JtLeftPanel } from "./components/jt-left-panel";
import type { JtRightPanel } from "./components/jt-right-panel";
import type { ConversationListState } from "./state/conversations";
import { connectVoice, type VoiceMessage, type VoiceSnapshot } from "./voice";

afterEach(() => {
  document.body.replaceChildren();
  vi.unstubAllGlobals();
});

const emptyList: ConversationListState = {
  pinned: [],
  recents: [],
  hasMoreRecents: false,
  loadingRecents: false,
  search: null,
  showArchived: false,
  sort: { pinned: "manual", recents: "recency" },
  activeId: null,
  error: null,
};

const builtIn = { id: "BuiltInMicrophoneDevice", name: "MacBook Pro Microphone" };
const headset = { id: "headset-uid", name: "WH-1000XM6" };

async function mount() {
  const sent: VoiceMessage[] = [];
  // Layout is outside this test; the test document has no scrolling.
  vi.stubGlobal("requestAnimationFrame", () => 0);
  vi.stubGlobal("cancelAnimationFrame", () => {});
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  vi.stubGlobal("webkit", { messageHandlers: { voice: { postMessage: (message: VoiceMessage) => sent.push(message) } } });
  const left = document.createElement("jt-left-panel") as JtLeftPanel;
  left.list = emptyList;
  const right = document.createElement("jt-right-panel") as JtRightPanel;
  document.body.append(left, right);
  connectVoice(left, right);
  return { sent, left, right };
}

async function openSettings(left: JtLeftPanel) {
  await left.updateComplete;
  left.querySelector<HTMLButtonElement>(".sidebar-footer-bar__settings")!.click();
  await left.updateComplete;
  const menu = left.querySelector("jt-menu") as HTMLElement & { updateComplete: Promise<boolean> };
  await menu.updateComplete;
  // Models, Usage, Pause everything, Captions and Drawing sounds lead the menu; the voice choices follow.
  const [models, usage, pause, captions, sounds, ...voice] = [...left.querySelectorAll<HTMLButtonElement>("[role=menuitem]")];
  expect(models.textContent?.trim()).toBe("Models…");
  expect(usage.textContent?.trim()).toBe("Usage…");
  expect(pause.textContent?.trim()).toBe("Pause everything");
  expect(label(captions)).toMatch(/^Captions( ✓)?$/);
  expect(label(sounds)).toMatch(/^Drawing sounds( ✓)?$/);
  return voice;
}

function receive(
  snapshot: Omit<VoiceSnapshot, "inputMode" | "wakeWord" | "captions" | "drawingSounds" | "keyboardAccessDenied"> & Partial<VoiceSnapshot>,
) {
  window.hudVoice.receive({ inputMode: "pushToTalk", wakeWord: false, captions: true, drawingSounds: true, keyboardAccessDenied: false, ...snapshot });
}

const label = (item: HTMLElement) => item.textContent?.replace(/\s+/g, " ").trim();

it("lists System Default and the microphones, marks the choice, and sends a new choice to the shell", async () => {
  const { sent, left } = await mount();
  receive({ microphone: { selectedId: null, selectedName: null, devices: [builtIn, headset] }, problem: null });

  const items = await openSettings(left);
  expect(items.map(label)).toEqual([
    "Push to Talk ✓",
    "Always Listening",
    "Listen for “Hey JT”",
    "System Default ✓",
    "MacBook Pro Microphone",
    "WH-1000XM6",
  ]);

  items[4].click();
  expect(sent).toEqual([{ type: "set-microphone", id: builtIn.id }]);
});

it("keeps an unplugged choice as disconnected and sends nothing when the current choice is picked again", async () => {
  const { sent, left } = await mount();
  receive({ microphone: { selectedId: headset.id, selectedName: headset.name, devices: [builtIn] }, problem: null });

  const items = await openSettings(left);
  expect(items.slice(3).map(label)).toEqual([
    "System Default",
    "MacBook Pro Microphone",
    "WH-1000XM6 (disconnected) ✓",
  ]);

  items[5].click();
  expect(sent).toEqual([]);

  (await openSettings(left))[3].click();
  expect(sent).toEqual([{ type: "set-microphone", id: null }]);
});

it("shows a microphone problem in place of the status, with its action, until it clears", async () => {
  const { sent, right } = await mount();
  right.status = "connected";
  const microphone = { selectedId: null, selectedName: null, devices: [builtIn] };

  receive({ microphone, problem: "microphone-denied" });
  await right.updateComplete;
  expect(right.querySelector(".status")?.textContent).toContain("Microphone access is off. Typing still works.");
  right.querySelector<HTMLButtonElement>(".status__action")!.click();
  expect(sent).toEqual([{ type: "open-microphone-settings" }]);

  receive({ microphone, problem: "microphone-restarting" });
  await right.updateComplete;
  expect(right.querySelector(".status")?.textContent).toContain("Microphone stopped — restarting…");
  expect(right.querySelector(".status__action")).toBeNull();

  receive({ microphone, problem: "microphone-failed" });
  await right.updateComplete;
  expect(right.querySelector(".status")?.textContent).toContain("Microphone failed. Typing still works.");
  right.querySelector<HTMLButtonElement>(".status__action")!.click();
  expect(sent).toEqual([{ type: "open-microphone-settings" }, { type: "retry-microphone" }]);

  receive({ microphone, problem: null });
  await right.updateComplete;
  expect(right.querySelector(".status")?.textContent).toBe("connected");
});

it("shows the chosen input mode and sends only a change of mode to the shell", async () => {
  const { sent, left } = await mount();
  const microphone = { selectedId: null, selectedName: null, devices: [builtIn] };
  receive({ microphone, problem: null, inputMode: "alwaysListening" });

  const items = await openSettings(left);
  expect(items.slice(0, 2).map(label)).toEqual(["Push to Talk", "Always Listening ✓"]);
  items[1].click();
  expect(sent).toEqual([]);

  (await openSettings(left))[0].click();
  expect(sent).toEqual([{ type: "set-input-mode", mode: "pushToTalk" }]);
});

it("shows whether captions are on and asks the shell to turn them off or on", async () => {
  const { sent, left } = await mount();
  const microphone = { selectedId: null, selectedName: null, devices: [builtIn] };
  const captions = () => [...left.querySelectorAll<HTMLButtonElement>("[role=menuitem]")][3];

  receive({ microphone, problem: null });
  await openSettings(left);
  expect(label(captions())).toBe("Captions ✓");
  captions().click();

  receive({ microphone, problem: null, captions: false });
  await openSettings(left);
  expect(label(captions())).toBe("Captions");
  captions().click();
  expect(sent).toEqual([{ type: "set-captions", on: false }, { type: "set-captions", on: true }]);
});

it("shows whether drawing sounds are on and asks the shell to turn them off or on", async () => {
  const { sent, left } = await mount();
  const microphone = { selectedId: null, selectedName: null, devices: [builtIn] };
  const sounds = () => [...left.querySelectorAll<HTMLButtonElement>("[role=menuitem]")][4];

  receive({ microphone, problem: null });
  await openSettings(left);
  expect(label(sounds())).toBe("Drawing sounds ✓");
  sounds().click();

  receive({ microphone, problem: null, drawingSounds: false });
  await openSettings(left);
  expect(label(sounds())).toBe("Drawing sounds");
  sounds().click();
  expect(sent).toEqual([{ type: "set-drawing-sounds", on: false }, { type: "set-drawing-sounds", on: true }]);
});

it("explains denied keyboard access with Open Settings, after any microphone problem", async () => {
  const { sent, right } = await mount();
  right.status = "connected";
  const microphone = { selectedId: null, selectedName: null, devices: [builtIn] };

  receive({ microphone, problem: "microphone-failed", keyboardAccessDenied: true });
  await right.updateComplete;
  expect(right.querySelector(".status")?.textContent).toContain("Microphone failed. Typing still works.");

  receive({ microphone, problem: null, keyboardAccessDenied: true });
  await right.updateComplete;
  expect(right.querySelector(".status")?.textContent).toContain(
    "Input Monitoring is off, so the talk and stop keys don't work. Typing still works.",
  );
  right.querySelector<HTMLButtonElement>(".status__action")!.click();
  expect(sent).toEqual([{ type: "open-keyboard-settings" }]);
});

it("opens the Models dialog from the Settings menu", async () => {
  const { left } = await mount();
  const opened = vi.fn();
  left.addEventListener("open-model-settings", opened);
  await left.updateComplete;
  left.querySelector<HTMLButtonElement>(".sidebar-footer-bar__settings")!.click();
  await left.updateComplete;
  const menu = left.querySelector("jt-menu") as HTMLElement & { updateComplete: Promise<boolean> };
  await menu.updateComplete;
  left.querySelector<HTMLButtonElement>("[role=menuitem]")!.click();
  expect(opened).toHaveBeenCalledOnce();
});

it("offers “Hey JT” with push to talk, off by default, and sends only a change to the shell", async () => {
  const { sent, left } = await mount();
  const microphone = { selectedId: null, selectedName: null, devices: [builtIn] };
  receive({ microphone, problem: null });

  const items = await openSettings(left);
  expect(label(items[2])).toBe("Listen for “Hey JT”");
  items[2].click();
  expect(sent).toEqual([{ type: "set-wake-word", on: true }]);

  receive({ microphone, problem: null, wakeWord: true });
  const on = await openSettings(left);
  expect(label(on[2])).toBe("Listen for “Hey JT” ✓");
  on[2].click();
  expect(sent).toEqual([
    { type: "set-wake-word", on: true },
    { type: "set-wake-word", on: false },
  ]);

  // Always Listening hears turns by itself.
  receive({ microphone, problem: null, wakeWord: true, inputMode: "alwaysListening" });
  expect((await openSettings(left)).map(label)).not.toContain("Listen for “Hey JT” ✓");
});

it("shows what stops JT hearing “Hey JT”, with its action, after a microphone problem", async () => {
  const { sent, right } = await mount();
  right.status = "connected";
  const microphone = { selectedId: null, selectedName: null, devices: [builtIn] };
  const status = () => right.querySelector(".status")?.textContent;

  receive({ microphone, problem: "speech-recognition-denied" });
  await right.updateComplete;
  expect(status()).toContain("Speech Recognition is off, so JT can't listen for “Hey JT”. The talk keys still work.");
  right.querySelector<HTMLButtonElement>(".status__action")!.click();

  receive({ microphone, problem: "wake-word-unavailable" });
  await right.updateComplete;
  expect(status()).toContain("This Mac can't recognize speech on its own, so JT doesn't listen for “Hey JT”.");
  expect(right.querySelector(".status__action")).toBeNull();

  receive({ microphone, problem: "wake-word-failed" });
  await right.updateComplete;
  expect(status()).toContain("Listening for “Hey JT” stopped. The talk keys still work.");
  right.querySelector<HTMLButtonElement>(".status__action")!.click();

  receive({ microphone, problem: "microphone-silent", keyboardAccessDenied: true });
  await right.updateComplete;
  expect(status()).toContain("The microphone hears only silence, so JT can't hear “Hey JT”.");
  right.querySelector<HTMLButtonElement>(".status__action")!.click();

  expect(sent).toEqual([
    { type: "open-speech-recognition-settings" },
    { type: "retry-wake-word" },
    { type: "open-microphone-settings" },
  ]);
});

it.each(["speech-recognition-denied", "wake-word-failed"] as const)(
  "offers typing when %s and keyboard access is also denied",
  async (problem) => {
    const { sent, right } = await mount();
    const microphone = { selectedId: null, selectedName: null, devices: [builtIn] };

    receive({ microphone, problem, wakeWord: true, keyboardAccessDenied: true });
    await right.updateComplete;
    expect(right.querySelector(".status")?.textContent).toContain("Typing still works.");
    expect(right.querySelector(".status")?.textContent).not.toContain("The talk keys still work.");
    right.querySelector<HTMLButtonElement>(".status__action")!.click();
    expect(sent).toEqual([
      { type: problem === "speech-recognition-denied" ? "open-speech-recognition-settings" : "retry-wake-word" },
    ]);

    receive({ microphone, problem: null, wakeWord: true, keyboardAccessDenied: true });
    await right.updateComplete;
    expect(right.querySelector(".status")?.textContent).toContain("Input Monitoring is off");
  },
);
