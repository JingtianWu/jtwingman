import type { MenuItem } from "./components/jt-menu";
import type { JtLeftPanel } from "./components/jt-left-panel";
import type { JtRightPanel } from "./components/jt-right-panel";
import type { ConnectionState, ShellVoiceCommand } from "./conversations/session-switch";
import type { VoiceInputMode } from "./protocol/VoiceInputMode";

export type VoiceProblem =
  | "microphone-denied"
  | "microphone-restarting"
  | "microphone-failed"
  | "speech-recognition-denied"
  | "wake-word-unavailable"
  | "wake-word-failed"
  | "microphone-silent";

/// The shell's voice settings and what stops JT from hearing; the shell owns both.
export type VoiceSnapshot = {
  microphone: {
    /// Null is the system default.
    selectedId: string | null;
    selectedName: string | null;
    devices: { id: string; name: string }[];
  };
  problem: VoiceProblem | null;
  inputMode: VoiceInputMode;
  /// Listen for "Hey JT" in push to talk.
  wakeWord: boolean;
  /// Show what JT says as text while it is said.
  captions: boolean;
  /// Quiet sounds while JT draws.
  drawingSounds: boolean;
  /// macOS denied Input Monitoring, so the talk and stop keys do nothing.
  keyboardAccessDenied: boolean;
};

export type VoiceMessage =
  | ShellVoiceCommand
  | { type: "set-microphone"; id: string | null }
  | { type: "set-input-mode"; mode: VoiceInputMode }
  | { type: "set-wake-word"; on: boolean }
  | { type: "set-captions"; on: boolean }
  | { type: "set-drawing-sounds"; on: boolean }
  | { type: "retry-wake-word" }
  | { type: "open-speech-recognition-settings" }
  | { type: "retry-microphone" }
  | { type: "open-microphone-settings" }
  | { type: "open-keyboard-settings" };

export type VoiceNotice = { message: string; action?: { label: string; message: VoiceMessage } };

declare global {
  interface Window {
    /// The shell's voice session: its state for a conversation, and a session it lost.
    hudConnection: {
      receive(update: { threadId: string; state: ConnectionState }): void;
      ended(threadId: string): void;
    };
    hudVoice: { receive(snapshot: VoiceSnapshot): void };
  }
}

/// Asks the shell to change a voice setting or act on a problem.
export const VOICE_MESSAGE = "voice-message";

const MICROPHONE_PREFIX = "microphone:";
const INPUT_MODE_PREFIX = "input-mode:";
const WAKE_WORD_ITEM = "wake-word";
const CAPTIONS_ITEM = "captions";
const DRAWING_SOUNDS_ITEM = "drawing-sounds";

const INPUT_MODES: { mode: VoiceInputMode; label: string }[] = [
  { mode: "pushToTalk", label: "Push to Talk" },
  { mode: "alwaysListening", label: "Always Listening" },
];

type VoiceSettings = Pick<VoiceSnapshot, "microphone" | "inputMode" | "wakeWord" | "captions" | "drawingSounds">;

/// The Settings menu: captions, the sounds of drawing, how the user talks to JT, "Hey JT" with push
/// to talk, then the microphone.
export function voiceMenuItems(voice: VoiceSettings): MenuItem[] {
  return [
    { kind: "item", id: CAPTIONS_ITEM, label: "Captions", checked: voice.captions },
    { kind: "item", id: DRAWING_SOUNDS_ITEM, label: "Drawing sounds", checked: voice.drawingSounds },
    { kind: "separator" },
    { kind: "title", label: "Voice Input" },
    ...INPUT_MODES.map(({ mode, label }): MenuItem => ({
      kind: "item",
      id: INPUT_MODE_PREFIX + mode,
      label,
      checked: mode === voice.inputMode,
    })),
    // The wake word starts push-to-talk turns, so it is offered with push to talk.
    ...(voice.inputMode === "pushToTalk"
      ? [{ kind: "item", id: WAKE_WORD_ITEM, label: "Listen for “Hey JT”", checked: voice.wakeWord } satisfies MenuItem]
      : []),
    { kind: "separator" },
    ...microphoneMenuItems(voice.microphone),
  ];
}

/// The message for a Settings menu choice, or null when it changes nothing.
export function voiceChoice(itemId: string, voice: VoiceSettings): VoiceMessage | null {
  if (itemId === CAPTIONS_ITEM) return { type: "set-captions", on: !voice.captions };
  if (itemId === DRAWING_SOUNDS_ITEM) return { type: "set-drawing-sounds", on: !voice.drawingSounds };
  if (itemId === WAKE_WORD_ITEM) return { type: "set-wake-word", on: !voice.wakeWord };
  if (itemId.startsWith(INPUT_MODE_PREFIX)) {
    const mode = INPUT_MODES.find(({ mode }) => INPUT_MODE_PREFIX + mode === itemId)?.mode;
    return mode === undefined || mode === voice.inputMode ? null : { type: "set-input-mode", mode };
  }
  return microphoneChoice(itemId, voice.microphone);
}

function microphoneMenuItems(microphone: VoiceSnapshot["microphone"]): MenuItem[] {
  const { selectedId, selectedName, devices } = microphone;
  const items: MenuItem[] = [
    { kind: "title", label: "Microphone" },
    { kind: "item", id: MICROPHONE_PREFIX, label: "System Default", checked: selectedId === null },
  ];
  if (devices.length > 0) {
    items.push({ kind: "separator" });
    for (const device of devices) {
      items.push({
        kind: "item",
        id: MICROPHONE_PREFIX + device.id,
        label: device.name,
        checked: device.id === selectedId,
      });
    }
  }
  // A chosen microphone that is unplugged stays chosen; JT uses the system default meanwhile.
  if (selectedId !== null && !devices.some((device) => device.id === selectedId)) {
    items.push({
      kind: "item",
      id: MICROPHONE_PREFIX + selectedId,
      label: `${selectedName ?? selectedId} (disconnected)`,
      checked: true,
    });
  }
  return items;
}

function microphoneChoice(
  itemId: string,
  microphone: VoiceSnapshot["microphone"],
): VoiceMessage | null {
  if (!itemId.startsWith(MICROPHONE_PREFIX)) return null;
  const id = itemId.slice(MICROPHONE_PREFIX.length) || null;
  return id === microphone.selectedId ? null : { type: "set-microphone", id };
}

/// What stops JT hearing comes first: the shell sends a microphone problem before one with
/// "Hey JT", and either before the talk keys' access.
export function voiceNotice(snapshot: Pick<VoiceSnapshot, "problem" | "keyboardAccessDenied">): VoiceNotice | null {
  switch (snapshot.problem) {
    case "microphone-denied":
      return {
        message: "Microphone access is off. Typing still works.",
        action: { label: "Open Settings", message: { type: "open-microphone-settings" } },
      };
    case "microphone-restarting":
      return { message: "Microphone stopped — restarting…" };
    case "microphone-failed":
      return {
        message: "Microphone failed. Typing still works.",
        action: { label: "Try again", message: { type: "retry-microphone" } },
      };
    case "speech-recognition-denied":
      return {
        message: `Speech Recognition is off, so JT can't listen for “Hey JT”. ${snapshot.keyboardAccessDenied ? "Typing still works." : "The talk keys still work."}`,
        action: { label: "Open Settings", message: { type: "open-speech-recognition-settings" } },
      };
    case "wake-word-unavailable":
      return { message: "This Mac can't recognize speech on its own, so JT doesn't listen for “Hey JT”." };
    case "wake-word-failed":
      return {
        message: `Listening for “Hey JT” stopped. ${snapshot.keyboardAccessDenied ? "Typing still works." : "The talk keys still work."}`,
        action: { label: "Try again", message: { type: "retry-wake-word" } },
      };
    case "microphone-silent":
      return {
        message: "The microphone hears only silence, so JT can't hear “Hey JT”.",
        action: { label: "Open Settings", message: { type: "open-microphone-settings" } },
      };
    case null:
      break;
  }
  if (snapshot.keyboardAccessDenied) {
    return {
      message: "Input Monitoring is off, so the talk and stop keys don't work. Typing still works.",
      action: { label: "Open Settings", message: { type: "open-keyboard-settings" } },
    };
  }
  return null;
}

/// Shows the shell's voice settings in the left panel's menu and its problems in the chat.
export function connectVoice(left: JtLeftPanel, right: JtRightPanel): void {
  window.hudVoice = {
    receive(snapshot) {
      left.voice = snapshot;
      right.notice = voiceNotice(snapshot);
    },
  };
  const post = (event: Event) => {
    const message = (event as CustomEvent<VoiceMessage>).detail;
    window.webkit.messageHandlers.voice?.postMessage(message);
  };
  left.addEventListener(VOICE_MESSAGE, post);
  right.addEventListener(VOICE_MESSAGE, post);
}
