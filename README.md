<h1 align="center">JTWingman</h1>

<h3 align="center">Meet JTWingman, a personal JARVIS for your Mac.</h3>

<p align="center">
  <img src="docs/images/hero.webp" width="860" alt="JT in motion: it plays a chess move, slides 2048 tiles, draws an orbit, builds a four-stroke engine in 3D, and asks before it takes over the screen.">
</p>

Skydive uses your computer while you speak to it. Personal agents work while you're away. **JTWingman does both.**

You talk. JT sees your screen, uses your apps, explains anything in live 3D, and finishes the long, complex jobs on its own. Talk over your music and it fades for the two of you, then swells back like a movie soundtrack.

**Watch the full demo, with sound:**

https://github.com/user-attachments/assets/68d9a48c-b181-43ea-9477-eb2e907771bf

## What it does

<table>
  <tr>
    <td width="50%"><img src="docs/images/chess.webp" alt="JT makes a move on a chess board in Chrome."><br><b>Runs your Mac.</b> Say what you want. JT clicks, types and moves through your apps until it's done.</td>
    <td width="50%"><img src="docs/images/engine-3d.webp" alt="An engine builds itself in 3D and runs."><br><b>Explains anything in live 3D.</b> Ask how it works, and JT builds it in front of you while it talks you through it.</td>
  </tr>
  <tr>
    <td><img src="docs/images/apps-2048.webp" alt="JT plays a game on a website."><br><b>Takes on the web.</b> Finds it, opens it, fills it in, finishes it.</td>
    <td><img src="docs/images/orbit-2d.webp" alt="A drawing grows while JT explains it."><br><b>Draws as it talks.</b> Physics, math, plans, ideas. The picture appears as JT says the words.</td>
  </tr>
  <tr>
    <td><img src="docs/images/reminder.webp" alt="JT's mailbox, with a reminder in it."><br><b>Works while you're away.</b> Hand it research, files, code or a whole project and walk off. The results wait in your mailbox.</td>
    <td><img src="docs/images/asks-first.webp" alt="JT asks before it brings an app to the front."><br><b>Answers to you.</b> JT asks before it sends something or takes over your screen. You decide with one click.</td>
  </tr>
</table>

**And everything in between.** It writes code with Codex, Claude Code and Gemini CLI. It searches the web, reads your files, PDFs, videos and podcasts, fills in forms, and runs your shortcuts. It keeps your reminders and notes, briefs you every morning, and watches a page or a price until something changes.

**Your models, your keys.** Pick the voice and the brain separately. The brain can even run on your own Mac.

## How it works

<p align="center">
  <img src="docs/images/jtwingman.svg" width="560" alt="You talk or type to JT. Fast thinking answers live and passes harder requests to slow thinking. Quick actions go straight to your Mac, longer tasks go to agents, and results and questions come back through the mailbox for your approval.">
</p>

- **Fast thinking** is a realtime voice model. It holds the conversation and does simple things at once, such as pausing music.
- **Slow thinking** is a reasoning model. It takes everything else: it answers, draws, or starts a background task.
- **Agents** do the longer work: computer use through [Cua](https://github.com/trycua/cua)'s driver, browser use in JT's own browser, and coding agents over the Agent Client Protocol.

### How a drawing is made

<p align="center">
  <img src="docs/images/how-a-drawing-is-made.png" width="860" alt="The model writes one sentence together with the shapes to draw, as data. JT speaks the sentence and draws each shape as its words are said.">
</p>

The engine and orbit lessons ship with JT. The model draws everything else live.

## Requirements

- macOS 14 or later
- Xcode
- [Rust](https://rustup.rs), through rustup
- Node.js 22.15 or later, and [pnpm](https://pnpm.io) 10.34.5 or later
- [Bun](https://bun.sh), CMake, Python 3.11 or later, and [just](https://github.com/casey/just)
- About 10 GB of free disk space
- An API key (see [Models](#models))

## Build and run

```bash
git clone https://github.com/JingtianWu/jtwingman.git
cd jtwingman
just package-mac-app
open dist/JT.app
```

The build signs the app with a certificate from your keychain, which is how JT tells its own app from other programs when you approve something. A free Apple account can create an Apple Development certificate in Xcode.

On first launch:

1. Open **Settings** and add an API key.
2. Hold **Control + Option** to talk, or switch to **Always Listening** in Settings. You can also type.
3. macOS asks for the microphone, and for Input Monitoring, which the talk keys need. It asks for Accessibility and Screen Recording only when JT first needs them to use your apps.

Something to try: "Explain how a four-stroke engine works, in 3D."

## Models

You choose the voice model and the reasoning model separately, in Settings.

| | Providers |
|---|---|
| Voice | OpenAI Realtime, Qwen Omni Realtime |
| Reasoning | OpenAI, Anthropic, Google, Amazon Bedrock, OpenRouter, DeepSeek, Mistral, Qwen, Z.AI, Moonshot and others; local models through Ollama, LM Studio, llama.cpp and vLLM |

One OpenAI key is enough for voice, reasoning and JT's own tasks. Codex and Gemini CLI tasks use your own sign-in to them. For Claude Code tasks, add an Anthropic API key in JT or set `CLAUDE_CODE_OAUTH_TOKEN` in your shell.

## Permissions

| Mode | What JT may do |
|---|---|
| Read Only | Look, not change. It asks before a command changes a file or goes online. |
| **Guarded** (default) | Change files in your home folder. It asks before a command goes beyond that or online. Claude Code and Gemini CLI ask before each change. |
| Workspace | Like Guarded, but beyond your home folder an AI normally decides, and you are asked only when it can't. |
| Full Access | Change any file, run commands and go online without asking. |

In every mode, tasks in your apps ask before they send something or come to the front.

In a signed build, an approval click counts only when it comes from your own mouse, trackpad or keyboard, not from another program. [Who may approve](hud/README.md#who-may-approve) has the details.

## Privacy

- Conversations, settings and credentials are stored on your Mac, in `~/.jtwingman`.
- What you say, what you type, and the screens and files JT reads for you are sent to the model providers you choose.

## Code map

| Folder | What is in it |
|---|---|
| `hud/web` | The interface: conversations, chat, mailbox, settings (TypeScript, Lit) |
| `hud/shell/macos` | The Mac app: windows, microphone and playback, drawings, approvals (Swift) |
| `codex-rs/app-server` | The backend process and its JSON-RPC API |
| `codex-rs/core` | Conversations, tools, and how voice hands work to reasoning |
| `codex-rs/voice` | What JT asks of a voice provider |
| `codex-rs/sketch` | The format of drawn explanations, and the built-in lessons |
| `codex-rs/executor` | Background agents |
| `codex-rs/scheduler`, `codex-rs/inbox` | Reminders and schedules, and the mailbox |
| `codex-rs/ext` | Computer use, browser, desktop tools, skills, web search |
| `browser` | The browser service |

Crates keep the `codex-` prefix of the project they come from.

[hud/README.md](hud/README.md) covers running the app in development, its environment variables and who may approve what.

## Contributing

Issues and pull requests are welcome.

## License

[Apache License 2.0](LICENSE). Copyright 2026 Jingtian Wu.

JTWingman's backend is a modified version of [OpenAI Codex](https://github.com/openai/codex), and it includes code from [OpenClaw](https://github.com/openclaw/openclaw) and other projects. [NOTICE](NOTICE) and [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) credit all of them. JTWingman is an independent project and is not affiliated with OpenAI or any other company named here.
