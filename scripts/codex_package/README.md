# Codex package builder

This package contains the implementation behind `scripts/build_codex_package.py`.
The top-level script is the stable executable entry point; these modules keep the
package-building logic split by responsibility.

Run the builder through `just`:

```bash
just assemble-codex-package --help
just assemble-codex-package --variant codex-app-server
just assemble-codex-package --target x86_64-apple-darwin
```

The builder creates a canonical Codex package directory:

```text
.
├── codex-package.json
├── bin
│   ├── codex-app-server
│   ├── codex-code-mode-host
│   ├── executors
│   │   └── codex-acp
│   └── browser
│       ├── bin/node
│       ├── dist/main.js
│       └── node_modules
├── codex-resources
│   └── libpdfium.dylib
└── codex-path
    └── rg
```

The package directory is the primary artifact. Archive formats such as
`.tar.gz`, `.tar.zst`, and `.zip` are serializations of that directory.

If `--target` is omitted, the builder uses the release target for the current
macOS host architecture. If
`--package-dir` is omitted, the builder creates a new temporary directory and
prints its path after the package is built.

The retained package variant is `codex-app-server`. The `--package-version` flag sets the version in
`codex-package.json`; it defaults to `[workspace.package].version` in
`codex-rs/Cargo.toml`.

## Source-built artifacts

Artifacts built from this repository are built by the package builder in one
grouped `cargo build` command per package when they are needed and no prebuilt
override was provided:

- all targets: the selected entrypoint, unless `--entrypoint-bin` is provided
- all targets: `codex-code-mode-host`, unless `--code-mode-host-bin` is provided

The default cargo profile is `dev-small` because local iteration should favor
fast, small builds. Release jobs should pass `--cargo-profile release` and an
explicit target. Release jobs that already built and signed/notarized the
entrypoint should pass `--entrypoint-bin` so the package contains that exact
binary instead of rebuilding it.

Release jobs should likewise pass `--code-mode-host-bin` so the package contains
the signed host executable beside the signed entrypoint.

When the builder source-builds an entrypoint for a macOS target, it
downloads and verifies the matching Codex-built V8 release pair before invoking
Cargo and sets `RUSTY_V8_ARCHIVE` plus `RUSTY_V8_SRC_BINDING_PATH` for that
build. Explicit overrides remain authoritative when both variables are already set. Set
`V8_FROM_SOURCE=1` to leave the build with the `v8` crate source-build path.

`rg` is not built from this repository, so the builder fetches it from the
DotSlash manifest at `scripts/codex_package/rg`. Downloaded archives are cached
under `$TMPDIR/codex-package/<target>-rg` and are reused only after the recorded
size and SHA-256 digest have been verified. Pass `--rg-bin` to use a local
ripgrep executable instead.

PDFium, which the backend loads to read attached PDFs, is fetched the same way
from `scripts/codex_package/pdfium` (bblanchon/pdfium-binaries) and cached under
`$TMPDIR/codex-package/<target>-pdfium`. Pass `--pdfium-lib` to use a local
`libpdfium.dylib` instead.

`codex-acp`, the adapter through which the backend hands work to Codex, has no
release binaries, so the builder compiles its pinned npm package with `bun`, as
the adapter's own bundle scripts do, with JT's patch
`patches/codex-acp@<version>.patch` applied to the package's bundle first. The
patch passes a goal's token budget to Codex; a patch that does not apply fails
the build. The tarball is checked against its recorded npm integrity and cached
under `$TMPDIR/codex-package/codex-acp-<version>`.
The compiled adapter does not include Codex; the backend gives it the user's
installed `codex`. Pass `--codex-acp-bin` to use a prebuilt adapter instead.

JT's browser service, which the backend starts for reasoning's browser tool, is
the repo's `browser/` package: `pnpm build` bundles it into `dist/`, and `pnpm
deploy --prod` installs its production packages beside the bundle. It runs on
the official Node release (`NODE_VERSION` in `browser.py`), whose tarball is
checked against the release's `SHASUMS256.txt` and cached under
`$TMPDIR/codex-package/node-<version>`. The deploy installs the native packages
of the machine it runs on, so the service is built only for the host's
architecture; pass `--browser-service-dir` with a service built on the other
architecture to package it.
