# JT HUD

- `web/`: everything the user sees. TypeScript, shared by every OS. It talks to the backend only through the shell and never calls anything OS-specific.
- `shell/macos/`: the Mac app. Swift. It owns the windows, hover, hotkey, audio, captions, drawings and animations, and carries JSON-RPC messages between the backend and `web/`.

## Run in development

```
# From the repository root, once:
pnpm install
(cd codex-rs && cargo build --bin codex-app-server --bin codex-code-mode-host)

# In one terminal:
cd hud/web && pnpm dev

# In another:
cd hud/shell/macos && JT_HOME="$HOME/.jtwingman-dev" JT_BACKEND=<repo>/codex-rs/target/debug/codex-app-server swift run HUD
```

- `JT_BACKEND`: the backend to start. Required outside `JT.app`; the app registers its own as a background item, which macOS starts.
- `JT_HOME`: the backend's data folder. Defaults to `~/.jtwingman`, the installed app's folder; development passes `~/.jtwingman-dev` so it never touches it. It is never `~/.codex`, which belongs to the official Codex.
- `JT_PAGE`: the page to show. Defaults to `http://127.0.0.1:5173/` outside `JT.app`, and to the app's built page inside it.
- `JT_BROWSER_SERVICE_DIR`: JT's browser service, which the backend starts for reasoning's browser tool. `JT.app` carries its own; outside it, name the repo's `browser/` folder (after `pnpm install` and `pnpm --dir browser build`), or reasoning has no browser.
- `JT_DESKTOP_HELPER`: the desktop helper `jt-desktop` (`swift build --product jt-desktop` here), which the shell runs, as it runs the desktop driver, for the backend's desktop tools (such as `open_app`, `close_window`, `browser_action` and `open_file`). `JT.app` carries its own beside the backend; outside it, name the built helper, or JT has no desktop tools. The shell runs it so that macOS counts its work as JT's and names JT in any permission it asks for; a signed helper serves only the backend of its own team, on a socket in the data folder. A backend with no shell attached starts the named helper itself, but never the one `JT.app` carries: while `JT.app` is closed, the tools say to open it. Closing windows and acting on an exact browser window need Accessibility permission, which JT asks for the first time one of them is used.

An empty value counts as unset for each of them.

JT works across the computer, so the shell starts the backend in the home folder. The page reads that folder with `environment/info` and gives it to every conversation it creates or resumes; if a conversation reports another folder, its voice stays off.

A new conversation starts in the permission mode saved in `config.toml`. The backend saves Guarded in a data folder that has no mode saved and no conversations, so someone new starts there. A folder that has conversations and no saved mode keeps Full Access, which never asks. The picker under the message box changes one conversation's mode.

Add an API key in Settings; it stays in the data folder, and voice and tools share it. Quit with Ctrl-C.

The shell owns the audio: it captures the microphone, sends it as `thread/voice/appendAudio`, and plays the audio of `thread/voice/event` itself. Audio never passes through `web/`. The microphone permission belongs to the app that launches the shell.

Voice has two modes, chosen in Settings and remembered by the shell; the shell adds the mode to every `thread/voice/start`:

- Push to talk (the default): hold Control+Option to talk and release to send; Fn while holding takes the turn back. The shell keeps a plain microphone unit running while JT is open, without voice processing, and forwards its audio only while the keys are held, reporting each press, release and take-back as `thread/voice/voiceTurn`. Other audio is lowered from the press until JT's reply has finished.
- Always listening: the microphone runs with Apple voice processing during a voice session, and the server decides when a turn ends. It keeps running while JT reconnects, so what is said then is answered once JT is back; it pauses when JT stops trying or waits for the network.

Until a microphone is chosen in Settings, JT listens to the Mac's own microphone, so a headset's microphone never takes over by default; System Default follows macOS's input.

While JT speaks, the shell shows its words as captions at the bottom of the display with the pointer, whether the panels are open or collapsed. It reads them from the `transcript` events it relays and reveals them by the audio its player has played. Captions is an item in the Settings menu, on by default; nothing is stored. To see captions, and JT's drawings, without a backend: `HUD --sketch-demo lines.json`, with lines such as `[{"text": "Codex is finished."}]` (see `SketchDemo.swift`).

While JT draws, the shell plays quiet pen and placing sounds on the same audio engine as JT's voice, so they stop with it and always listening treats them as JT's own speech. Drawing sounds is an item in the Settings menu, on by default.

Control+Fn stops JT in both modes; while JT reconnects, it also drops the reply JT would give once back. The keys are only observed, never swallowed, and need Input Monitoring: the shell asks macOS once at launch, and after a denial the page offers Open Settings.

## Who may approve

Approving something, answering a question, widening what JT may do, resuming everything after a pause, changing accounts and talking to JT are the user's own acts. The backend takes them only from `JT.app`'s own process, which it tells by the kernel and the code signature, and refuses them to every other client: the relay (`codex-app-server attach`), WebSocket and standard input. Those can still read, decline, cancel, pause and stop. `codex-rs/app-server/src/user_authority.rs` decides this for every method.

`JT.app` therefore carries the page's messages on its own connection, and its gate (`PageGate.swift`) sends one that grants something only within two seconds of the user's own click, Return or Space in JT's window; one press sends one. A new conversation starts without a press only in a mode that asks, or in one the user already chose. When `JT.app` shows another page (`JT_PAGE`), or the backend does not recognize it, as when it was replaced while running, the relay carries the page's messages and the backend refuses what only the user may do.

**A development build is weaker.** A backend no team signed cannot tell `JT.app` from any other process of the same user, so every client that reaches it, an agent's command included, may approve. Only the shell's gate still holds. Don't give such a backend work you would not let approve itself.

Neither is a sandbox: a program running as the user with full access to the Mac can still change JT's files, such as `config.toml`, or type into JT's window if macOS lets it control other apps.

## Build `JT.app`

```
just package-mac-app
```

builds the page, the shell and the backend package (release; `BUILD_CONFIG=debug` for a faster build), signs them with a signing certificate from the keychain (`SIGN_IDENTITY` names one), and writes `dist/JT.app`. `JT_INSTALL=1` also replaces `/Applications/JT.app`, stopping it first.

Inside the app, `Contents/MacOS/JT` is the shell, `Contents/Resources/web` the built page, which the shell serves to the web view as `jt-hud://app/`, and `Contents/Resources/codex` the backend package, with `rg`, PDFium and the `codex-acp` adapter through which JT hands work to the user's Codex (building it needs `bun`). Opened from Finder, the shell's and the backend's messages go to `~/Library/Logs/JT/JT.log`. A left click on the menu-bar item shows the HUD; a right click or Control-click opens its menu, with Quit. To run the installed app on the development data folder: `open --env JT_HOME="$HOME/.jtwingman-dev" /Applications/JT.app`.

`web/src/protocol/` is generated from the backend's experimental protocol export by `pnpm protocol`, which the other scripts run first.
