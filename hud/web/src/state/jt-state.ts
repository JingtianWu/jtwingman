/// What JT is doing, in the words of the Daily Context card, by the shell's name for each state
/// (`HudState.swift`). The shell decides it from the talk keys, the voice session and what is
/// playing, and shows it on the collapsed bars too.
const STATES = {
  connecting: "Connecting",
  idle: "Ready",
  listening: "Listening",
  thinking: "Thinking",
  speaking: "Speaking",
  failed: "Voice is off",
};

export type JtState = keyof typeof STATES;

declare global {
  interface Window {
    /// The shell's report of JT's state: once when the page is ready, then at each change.
    hudState: { receive(state: JtState): void };
  }
}

/// Shows JT's state in the Daily Context card.
export function connectJtState(left: { activity: string }): void {
  window.hudState = {
    receive(state) {
      left.activity = STATES[state];
    },
  };
  window.hudState.receive("connecting");
}
