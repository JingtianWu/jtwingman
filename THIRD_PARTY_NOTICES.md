# Third-party notices

JTWingman is licensed under the [Apache License 2.0](LICENSE). It contains code, text and data from the projects below,
under their own licences. Except where an entry says otherwise, JTWingman changed what it took.

JTWingman is not affiliated with or endorsed by any of these projects or their owners. Their names are used only to say
where code came from.

- [MIT License](#mit-license)
- [Apache License 2.0](#apache-license-20)
- [BSD 3-Clause License](#bsd-3-clause-license)
- [ISC License](#isc-license)
- [Mozilla Public License 2.0](#mozilla-public-license-20)
- [Downloaded when you build](#downloaded-when-you-build)

## MIT License

### OpenClaw

<https://github.com/openclaw/openclaw>

```text
Copyright (c) 2026 OpenClaw Foundation
```

The browser service (`browser/`); model provider adapters, sign-ins, the provider registry and model lists (the `anthropic`, `apple-fm`, `bedrock`, `chat-completions`, `google`, `google-auth`, `login`, `model-provider`, `model-provider-info`, `models-manager`, `ollama`, `radius`, `tool-call-repair` and `transcript-policy` crates, and parts of `app-server`, `codex-api`, `core`, `history`, `protocol`, `scheduler` and `tools`, in `codex-rs/`); the HUD's chat, Markdown, attachments, menus, styles and file icons (`hud/web`); parts of the Mac shell, such as microphone capture and playback (`hud/shell/macos/Sources/HUD`); the app packaging and signing scripts (`scripts/`). Code was copied, ported to Rust and changed.

### Pi

<https://github.com/earendil-works/pi-mono>

```text
Copyright (c) 2025 Mario Zechner
```

OpenClaw adapted parts of its code from Pi. JTWingman has that code through OpenClaw.

### open-codex-computer-use

<https://github.com/iFurySt/open-codex-computer-use>

```text
Copyright (c) 2026 Leo
```

The desktop control library, `hud/shell/macos/Sources/JTWingmanComputerUse`: the code that draws and moves the agent's cursor, accessibility snapshots, app discovery, window capture, key parsing, permissions and tool definitions, copied and changed. The cursor's images are JTWingman's own.

### Cua Driver

<https://github.com/trycua/cua>

```text
Copyright (c) 2025 Cua AI, Inc.
```

Keyboard, value-setting and background input code in `hud/shell/macos/Sources/JTWingmanComputerUse/Execution`; the structure of the cursor theme made by `hud/shell/macos/Resources/cursor-themes/build_jt_cursor.py`.

### yabai

<https://github.com/asmvik/yabai>

```text
Copyright (c) 2019 Åsmund Vikane
```

The event records that focus a window without raising it, in `InputSimulation.swift`, by way of the two projects above.

### Hermes Agent

<https://github.com/NousResearch/hermes-agent>

```text
Copyright (c) 2025 Nous Research
```

The goal judge's and goal loop's prompts (`codex-rs/prompts/templates/goal`) and rules (`codex-rs/core/src/goal_judge.rs`, `executors.rs`); the table of model prices and its rules (`codex-rs/usage`); the list of destructive shortcuts, the keys withheld from commands and cancelling a model request that a new one replaces (`tools/worker_gate.rs`, `config/provider_keys.rs` and `reasoning_delegation.rs` in `codex-rs/core/src`).

### remindctl

<https://github.com/steipete/remindctl>

```text
Copyright (c) 2026 Peter Steinberger
```

Reading dates and changing reminders: `RemindersService.swift` and `EventKitRemindersStore.swift` in `hud/shell/macos/Sources/JTDesktop`, and their tests.

### summarize

<https://github.com/steipete/summarize>

```text
Copyright (c) 2026 Peter Steinberger
```

Finding a podcast episode's published transcript: `codex-rs/media-transcripts/src/podcast.rs`, `podcast/feed.rs` and their tests.

### youtube-transcript-api

<https://github.com/jdepoix/youtube-transcript-api>

```text
Copyright (c) 2018 Jonas Depoix
```

Reading a video's captions: `codex-rs/media-transcripts/src/youtube.rs`, `youtube/`, and their tests.

### MarkItDown

<https://github.com/microsoft/markitdown>

```text
Copyright (c) Microsoft Corporation.
```

The PowerPoint converter, ported to Rust: `codex-rs/attachments/src/presentation.rs`.

### python-pptx

<https://github.com/scanny/python-pptx>

```text
Copyright (c) 2013 Steve Canny, https://github.com/scanny
```

Rules for placeholders, titles and charts that the PowerPoint converter follows.

### calamine

<https://github.com/tafia/calamine>

```text
Copyright (c) 2016 Johann Tuffe
```

Parsing steps followed in `codex-rs/attachments/src/workbook_bounds.rs`, and the workbooks in `codex-rs/attachments/tests/fixtures`. calamine is also a dependency.

### pdf-lib

<https://github.com/Hopding/pdf-lib>

```text
Copyright (c) 2019 Andrew Dillon
```

PDF form filling and drawing, ported to Rust: `codex-rs/utils/pdf/src/form`.

### standard-fonts

<https://github.com/Hopding/standard-fonts>

```text
Copyright (c) 2018 Andrew Dillon
```

Helvetica's character widths and kerning in `codex-rs/utils/pdf/src/form/helvetica.rs`. No font file is included.

### OpenMuse

<https://github.com/CopilotKit/openmuse>

```text
Copyright (c) 2026 OpenMuse contributors
```

Comparing a page with its last check (`codex-rs/watches/src/page_diff.rs` and its tests); PDF form rules, messages and a sample form (`codex-rs/utils/pdf`); the form agent's instructions (`codex-rs/prompts/templates/worker/pdf_form.md`); the review of exact drafts (`codex-rs/core/src/tools/handlers/request_confirmation.rs`).

### LibreChat

<https://github.com/danny-avila/LibreChat>

```text
Copyright (c) 2026 LibreChat
```

Reordering pinned conversations and a file preview helper: `drag.ts` and `ordering.ts` in `hud/web/src/conversations`, and `hud/web/src/attachments/file-preview.ts`; offering Anthropic's own web search (`codex-rs/anthropic/src/request.rs`).

### Plyr

<https://github.com/sampotts/plyr>

```text
Copyright (c) 2017 Sam Potts
```

Video keyboard controls: `hud/web/src/attachments/video-keys.ts`.

### acpx

<https://github.com/openclaw/acpx>

```text
Copyright (c) 2025 OpenClaw Team
```

The way agent processes are started, kept and ended: `codex-rs/executor`.

### browser-use

<https://github.com/browser-use/browser-use>

```text
Copyright (c) 2024 Gregor Zunic
```

Step limits and screenshot rules for background agents: `session/thinking_steps.rs` and `worker_screenshots.rs` in `codex-rs/core/src`.

### models.dev

<https://github.com/anomalyco/models.dev>

```text
Copyright (c) 2025 models.dev
```

The model prices in `codex-rs/usage/data/models-dev-snapshot.json`.

### path-absolutize

<https://github.com/magiclen/path-absolutize>

```text
Copyright (c) 2018 magiclen.org (Ron Li)
```

`codex-rs/utils/absolute-path/src/absolutize.rs`. From Codex.

### Ratatui

<https://github.com/ratatui/ratatui>

```text
Copyright (c) 2016-2022 Florian Dehau
Copyright (c) 2023-2025 The Ratatui Developers
```

Credited by Codex in its NOTICE, and kept here.

### WezTerm

<https://github.com/wezterm/wezterm>

```text
Copyright (c) 2018-Present Wez Furlong
```

From Codex. Its licence is also in `third_party/wezterm/LICENSE`.

### Licence text

The copyright line of each project above, followed by:

```text
Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.

Third-party notices for incorporated or adapted code are recorded in
THIRD_PARTY_NOTICES.md.
```

## Apache License 2.0

The licence text is in [LICENSE](LICENSE). Unless an entry says otherwise, the files named here were changed by
JTWingman.

### OpenAI Codex

<https://github.com/openai/codex>

```text
Copyright 2025 OpenAI
```

The backend: most of `codex-rs/`, `bazel/`, `patches/`, `third_party/v8/`, `tools/` and the build files, last compared with release rust-v0.161.0. JTWingman has changed it widely: a file from Codex that differs from that release was changed by JTWingman, and a file that isn't in it was added by JTWingman or comes from another project named here.

### codex-acp

<https://github.com/agentclientprotocol/codex-acp>

```text
Copyright 2025 JetBrains s.r.o.
```

`scripts/codex_package/patches/codex-acp@1.10.0.patch` holds lines of its code with JTWingman's changes.

### Chrome DevTools MCP

<https://github.com/ChromeDevTools/chrome-devtools-mcp>

```text
Copyright 2025 Google LLC
```

`browser/patches/chrome-devtools-mcp@1.9.0.patch` holds lines of its code with OpenClaw's changes.

### LiveKit Agents

<https://github.com/livekit/agents>

```text
Copyright 2023 LiveKit, Inc.
```

A prompt, `codex-rs/prompts/templates/steps/news_maybe_told.md`; keeping a voice provider's context in step, ported to Rust in `voice_context.rs` and `voice_items.rs` (`codex-rs/codex-api/src/endpoint/realtime_websocket`); results of background tools in `codex-rs/core/src/executor_notices.rs`.

### Qwen Live Harness

<https://github.com/QwenLM/Qwen-Live-Harness>

```text
Copyright 2026 Qwen
```

The Qwen voice adapter, its voice list and prompts, ported to Rust: the `qwen_*.rs` and `voice_qwen*.rs` files in `codex-rs/codex-api/src/endpoint/realtime_websocket`, and `codex-rs/ext/web-search/src/qwen.rs`.

### DuckDuckGo's Apple browsers

<https://github.com/duckduckgo/apple-browsers>

```text
Copyright © 2021 DuckDuckGo. All rights reserved.
```

Finding a free name for a download: `hud/shell/macos/Sources/HUD/HudDownloads.swift`.

### memo

<https://github.com/antoniorodr/memo>

```text
Copyright the memo authors
```

Apple Notes scripts and the names of its Recently Deleted folder: `hud/shell/macos/Sources/JTDesktop/NotesScripts.swift`.

### OpenJarvis

<https://github.com/open-jarvis/OpenJarvis>

```text
Copyright 2025 The OpenJarvis Authors
```

The briefing agent's instructions, rewritten from its digest prompt: `codex-rs/prompts/templates/worker/briefing.md`.

### osquery

<https://github.com/osquery/osquery>

```text
Copyright (c) 2014-present, The osquery authors
```

The way a Spotlight query runs within a time limit: `hud/shell/macos/Sources/JTDesktop/FileSearchHandler.swift`. osquery is offered under Apache 2.0 or GPL 2.0; it is used here under Apache 2.0.

## BSD 3-Clause License

### MediaRemote Adapter

<https://github.com/ungive/mediaremote-adapter>

`third_party/mediaremote-adapter`, release 0.7.7, not changed. Parts of its tests are Copyright (c) 2025 Alexander5015.

```text
BSD 3-Clause License

Copyright (c) 2025, Jonas van den Berg and contributors

Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions are met:

1. Redistributions of source code must retain the above copyright notice, this
   list of conditions and the following disclaimer.

2. Redistributions in binary form must reproduce the above copyright notice,
   this list of conditions and the following disclaimer in the documentation
   and/or other materials provided with the distribution.

3. Neither the name of the copyright holder nor the names of its
   contributors may be used to endorse or promote products derived from
   this software without specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS"
AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE
DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR CONTRIBUTORS BE LIABLE
FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL
DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR
SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER
CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY,
OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
```

### WHATWG HTML Standard

<https://github.com/whatwg/html>

The named character references in `codex-rs/chat-completions/src/html_entities.json`.

```text
Copyright © WHATWG (Apple, Google, Mozilla, Microsoft).

Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions are met:

1. Redistributions of source code must retain the above copyright notice, this
   list of conditions and the following disclaimer.

2. Redistributions in binary form must reproduce the above copyright notice,
   this list of conditions and the following disclaimer in the documentation
   and/or other materials provided with the distribution.

3. Neither the name of the copyright holder nor the names of its
   contributors may be used to endorse or promote products derived from
   this software without specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS"
AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE
DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR CONTRIBUTORS BE LIABLE
FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL
DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR
SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER
CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY,
OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
```

### V8

<https://github.com/v8/v8>

The patches in `patches/` that change V8's source and build files hold lines of them. From Codex.

```text
Copyright 2006-2011, the V8 project authors. All rights reserved.
Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions are
met:

    * Redistributions of source code must retain the above copyright
      notice, this list of conditions and the following disclaimer.
    * Redistributions in binary form must reproduce the above
      copyright notice, this list of conditions and the following
      disclaimer in the documentation and/or other materials provided
      with the distribution.
    * Neither the name of Google Inc. nor the names of its
      contributors may be used to endorse or promote products derived
      from this software without specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS
"AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT
LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR
A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT
OWNER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL,
SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT
LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE,
DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY
THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
(INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
```

## ISC License

### Lucide

<https://github.com/lucide-icons/lucide>

Icons in `hud/web/src/lib/icons.ts`, some by way of OpenClaw.

```text
ISC License

Copyright (c) 2026 Lucide Icons and Contributors

Permission to use, copy, modify, and/or distribute this software for any
purpose with or without fee is hereby granted, provided that the above
copyright notice and this permission notice appear in all copies.

THE SOFTWARE IS PROVIDED "AS IS" AND THE AUTHOR DISCLAIMS ALL WARRANTIES
WITH REGARD TO THIS SOFTWARE INCLUDING ALL IMPLIED WARRANTIES OF
MERCHANTABILITY AND FITNESS. IN NO EVENT SHALL THE AUTHOR BE LIABLE FOR
ANY SPECIAL, DIRECT, INDIRECT, OR CONSEQUENTIAL DAMAGES OR ANY DAMAGES
WHATSOEVER RESULTING FROM LOSS OF USE, DATA OR PROFITS, WHETHER IN AN
ACTION OF CONTRACT, NEGLIGENCE OR OTHER TORTIOUS ACTION, ARISING OUT OF
OR IN CONNECTION WITH THE USE OR PERFORMANCE OF THIS SOFTWARE.

---

The following Lucide icons are derived from the Feather project:

airplay, alert-circle, alert-octagon, alert-triangle, aperture, arrow-down-circle, arrow-down-left, arrow-down-right, arrow-down, arrow-left-circle, arrow-left, arrow-right-circle, arrow-right, arrow-up-circle, arrow-up-left, arrow-up-right, arrow-up, at-sign, calendar, cast, check, chevron-down, chevron-left, chevron-right, chevron-up, chevrons-down, chevrons-left, chevrons-right, chevrons-up, circle, clipboard, clock, code, columns, command, compass, corner-down-left, corner-down-right, corner-left-down, corner-left-up, corner-right-down, corner-right-up, corner-up-left, corner-up-right, crosshair, database, divide-circle, divide-square, dollar-sign, download, external-link, feather, frown, hash, headphones, help-circle, info, italic, key, layout, life-buoy, link-2, link, loader, lock, log-in, log-out, maximize, meh, minimize, minimize-2, minus-circle, minus-square, minus, monitor, moon, more-horizontal, more-vertical, move, music, navigation-2, navigation, octagon, pause-circle, percent, plus-circle, plus-square, plus, power, radio, rss, search, server, share, shopping-bag, sidebar, smartphone, smile, square, table-2, tablet, target, terminal, trash-2, trash, triangle, tv, type, upload, x-circle, x-octagon, x-square, x, zoom-in, zoom-out

The MIT License (MIT) (for the icons listed above)

Copyright (c) 2013-present Cole Bemis

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

## Mozilla Public License 2.0

### Pocket Casts for Android

<https://github.com/Automattic/pocket-casts-android>

`codex-rs/media-transcripts/src/podcast/formats.rs` is a Rust port of its podcast transcript parsers and clean-up
(`TranscriptParser.kt`, `TranscripSanitization.kt` and `TranscriptJsonConverter.kt`). That one file, with JTWingman's
changes to it, is under the Mozilla Public License 2.0, not the Apache License 2.0. You can get a copy of the licence at
<https://mozilla.org/MPL/2.0/>.

## Downloaded when you build

These are not in this repository. Building JTWingman downloads them from their own releases, and the app it builds
contains them. If you give that app to anyone, include their licences too.

| Project                                                                                                                     | Licence                                                                              | Used for                         |
| --------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------ | -------------------------------- |
| [Cua Driver](https://github.com/trycua/cua) 0.76.3                                                                          | MIT                                                                                  | Operating apps in the background |
| [codex-acp](https://github.com/agentclientprotocol/codex-acp) 1.10.0                                                        | Apache 2.0                                                                           | Handing work to Codex            |
| [PDFium](https://pdfium.googlesource.com/pdfium/), built by [pdfium-binaries](https://github.com/bblanchon/pdfium-binaries) | Its own LICENSE, which includes BSD 3-Clause and Apache 2.0; MIT for the build files | Reading PDFs                     |
| [ripgrep](https://github.com/BurntSushi/ripgrep) 15.2.0                                                                     | MIT or Unlicense                                                                     | Searching files                  |
| [Node.js](https://nodejs.org)                                                                                               | MIT, with the notices in its own LICENSE                                             | Running the browser service      |
| [V8](https://v8.dev), through [rusty_v8](https://github.com/denoland/rusty_v8) as OpenAI Codex builds it                    | BSD 3-Clause; MIT                                                                    | Running code mode                |
| [Swift Atomics](https://github.com/apple/swift-atomics)                                                                     | Apache 2.0 with the Swift runtime exception                                          | Audio capture in the HUD         |

Rust, npm and Python packages are listed with exact versions in `codex-rs/Cargo.lock`, `pnpm-lock.yaml` and the
`uv.lock` files. Each has its own licence.
