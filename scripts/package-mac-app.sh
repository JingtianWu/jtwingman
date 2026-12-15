#!/bin/bash
set -euo pipefail

# Build and bundle JT: the HUD shell, its built page and the backend package.
# Outputs to dist/JT.app; JT_INSTALL=1 also installs it as /Applications/JT.app.

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
source "$ROOT_DIR/scripts/lib/plistbuddy.sh"
source "$ROOT_DIR/scripts/lib/mac-app-bundle.sh"
DEFAULT_APP_ROOT="$ROOT_DIR/dist/JT.app"
APP_ROOT="${JT_PACKAGE_APP_ROOT:-$DEFAULT_APP_ROOT}"
case "$APP_ROOT" in
  "$ROOT_DIR/dist/"*) ;;
  *)
    echo "ERROR: JT_PACKAGE_APP_ROOT must stay under $ROOT_DIR/dist" >&2
    exit 1
    ;;
esac
APP_DESTINATION="$APP_ROOT"
APP_STAGE_DIR=""
INSTALL_STAGE_DIR=""
INSTALL_DESTINATION="/Applications/JT.app"
SHELL_ROOT="$ROOT_DIR/hud/shell/macos"
PRODUCT="HUD"
APP_EXECUTABLE="JT"
BUNDLE_ID="${BUNDLE_ID:-com.jtwingman.jt}"
# JT.app's own version. The backend's crates keep the version of the Codex release they follow,
# which model services read. A change here also goes in the `User-Agent` of
# codex-rs/model-provider-info/src/registry.json.
JT_VERSION="0.1.0"
# Build numbers count up from here, one for each commit.
JT_BUILD_BASE=1000
BUILD_CONFIG="${BUILD_CONFIG:-release}"
case "$BUILD_CONFIG" in
  release) CARGO_PROFILE="release" ;;
  debug) CARGO_PROFILE="dev-small" ;;
  *)
    echo "ERROR: Unknown BUILD_CONFIG value: $BUILD_CONFIG (use release|debug)" >&2
    exit 1
    ;;
esac
BUILD_ARCH="$(uname -m)"
case "$BUILD_ARCH" in
  arm64) RUST_TARGET="aarch64-apple-darwin" ;;
  x86_64) RUST_TARGET="x86_64-apple-darwin" ;;
  *)
    echo "ERROR: Unsupported Mac architecture: $BUILD_ARCH" >&2
    exit 1
    ;;
esac
BUILD_GIT_COMMIT="$(cd "$ROOT_DIR" && git rev-parse HEAD 2>/dev/null || echo "unknown")"
GIT_COMMIT_COUNT=$(cd "$ROOT_DIR" && git rev-list --count HEAD 2>/dev/null || echo "0")
APP_VERSION="${APP_VERSION:-$JT_VERSION}"
APP_BUILD="${APP_BUILD:-$((JT_BUILD_BASE + GIT_COMMIT_COUNT))}"
# The backend's build, stamped into codex-app-server: `initialize` and `--version` report it,
# and JT.app restarts a running backend of another build. The version, the commit and the
# build time, so every package build is its own.
BUILD_TIMESTAMP="$(/bin/date -u +%Y-%m-%dT%H:%M:%SZ)"
BUILD_ID_COMMIT=""
if [[ "$BUILD_GIT_COMMIT" =~ ^[0-9a-f]{40}$ ]]; then
  BUILD_ID_COMMIT="-${BUILD_GIT_COMMIT:0:12}"
fi
JT_BUILD_ID="$(printf '%s' "${APP_VERSION}${BUILD_ID_COMMIT}-${BUILD_TIMESTAMP}" |
  LC_ALL=C /usr/bin/sed -E 's/[^A-Za-z0-9._-]+/-/g' | /usr/bin/cut -c1-96)"
export JT_BUILD_ID

cleanup_package_build() {
  [[ -z "$APP_STAGE_DIR" ]] || rm -rf "$APP_STAGE_DIR"
  [[ -z "$INSTALL_STAGE_DIR" ]] || rm -rf "$INSTALL_STAGE_DIR"
}

trap cleanup_package_build EXIT

PNPM_CMD=()

resolve_pnpm_cmd() {
  if command -v corepack >/dev/null 2>&1 && (cd "$ROOT_DIR" && corepack pnpm --version >/dev/null 2>&1); then
    PNPM_CMD=(corepack pnpm)
    return 0
  fi

  if command -v pnpm >/dev/null 2>&1; then
    PNPM_CMD=(pnpm)
    return 0
  fi

  echo "ERROR: pnpm is not on PATH and corepack pnpm is unavailable. Install pnpm or run with Node/Corepack on PATH." >&2
  exit 1
}

run_pnpm() {
  if [[ "${#PNPM_CMD[@]}" -eq 0 ]]; then
    resolve_pnpm_cmd
  fi
  (cd "$ROOT_DIR" && "${PNPM_CMD[@]}" "$@")
}

if [[ "${SKIP_PNPM_INSTALL:-0}" != "1" ]]; then
  echo "📦 Ensuring deps (pnpm install --frozen-lockfile)"
  run_pnpm install --frozen-lockfile
else
  echo "📦 Skipping pnpm install (SKIP_PNPM_INSTALL=1)"
fi

echo "📦 Building the page (pnpm build)"
run_pnpm --dir hud/web build

mkdir -p "$(dirname "$APP_DESTINATION")"
APP_STAGE_DIR="$(mktemp -d "$ROOT_DIR/dist/.jt-package.XXXXXX")"
APP_ROOT="$APP_STAGE_DIR/JT.app"

echo "🔨 Building $PRODUCT ($BUILD_CONFIG) [$BUILD_ARCH]"
SWIFT_BUILD_ARGS=(-c "$BUILD_CONFIG" --package-path "$SHELL_ROOT" --product "$PRODUCT" --arch "$BUILD_ARCH")
swift build "${SWIFT_BUILD_ARGS[@]}" -Xlinker -rpath -Xlinker @executable_path/../Frameworks
BIN_PRIMARY="$(swift build "${SWIFT_BUILD_ARGS[@]}" --show-bin-path)/$PRODUCT"
echo "pkg: binary $BIN_PRIMARY" >&2

echo "📦 Assembling replacement app bundle"
mkdir -p "$APP_ROOT/Contents/MacOS"
mkdir -p "$APP_ROOT/Contents/Resources"
mkdir -p "$APP_ROOT/Contents/Frameworks"

echo "🔨 Building the backend package ($CARGO_PROFILE) [$RUST_TARGET]"
CODEX_REPO_ROOT="$ROOT_DIR" /usr/bin/env python3 "$ROOT_DIR/scripts/build_codex_package.py" \
  --target "$RUST_TARGET" \
  --cargo-profile "$CARGO_PROFILE" \
  --package-version "$APP_VERSION" \
  --package-dir "$APP_ROOT/Contents/Resources/codex"

echo "🔨 Building the desktop helper (jt-desktop) ($BUILD_CONFIG) [$BUILD_ARCH]"
# JT.app runs the helper carried beside the backend, with the computer-use library's resources.
HELPER_BUILD_ARGS=(-c "$BUILD_CONFIG" --package-path "$SHELL_ROOT" --product jt-desktop --arch "$BUILD_ARCH")
swift build "${HELPER_BUILD_ARGS[@]}" -Xlinker -rpath -Xlinker @executable_path/../../../Frameworks
HELPER_BIN_DIR="$(swift build "${HELPER_BUILD_ARGS[@]}" --show-bin-path)"
HELPER_DEST="$APP_ROOT/Contents/Resources/codex/bin"
cp "$HELPER_BIN_DIR/jt-desktop" "$HELPER_DEST/jt-desktop"
chmod +x "$HELPER_DEST/jt-desktop"
/usr/bin/codesign --remove-signature "$HELPER_DEST/jt-desktop" 2>/dev/null || true
cp -R "$HELPER_BIN_DIR/HUD_JTWingmanComputerUse.bundle" "$HELPER_DEST/"

echo "🔨 Building the media adapter (MediaRemoteAdapter)"
# The helper reads and controls what's playing through the adapter in media/ beside it:
# /usr/bin/perl runs the script, which loads the framework; the test client checks that it works.
if ! command -v cmake >/dev/null 2>&1; then
  echo "ERROR: cmake is needed to build the media adapter from third_party/mediaremote-adapter" >&2
  exit 1
fi
ADAPTER_SOURCE="$ROOT_DIR/third_party/mediaremote-adapter"
ADAPTER_BUILD_DIR="$APP_STAGE_DIR/mediaremote-adapter-build"
cmake -S "$ADAPTER_SOURCE" -B "$ADAPTER_BUILD_DIR" -DCMAKE_BUILD_TYPE=Release
cmake --build "$ADAPTER_BUILD_DIR" --config Release
MEDIA_DEST="$HELPER_DEST/media"
mkdir -p "$MEDIA_DEST"
cp -R "$ADAPTER_BUILD_DIR/MediaRemoteAdapter.framework" "$MEDIA_DEST/"
cp "$ADAPTER_BUILD_DIR/MediaRemoteAdapterTestClient" "$MEDIA_DEST/"
cp "$ADAPTER_SOURCE/bin/mediaremote-adapter.pl" "$MEDIA_DEST/"

echo "📄 Copying Info.plist template"
INFO_PLIST_SRC="$SHELL_ROOT/Resources/Info.plist"
if [ ! -f "$INFO_PLIST_SRC" ]; then
  echo "ERROR: Info.plist template missing at $INFO_PLIST_SRC" >&2
  exit 1
fi
cp "$INFO_PLIST_SRC" "$APP_ROOT/Contents/Info.plist"
plist_set_string_required "$APP_ROOT/Contents/Info.plist" CFBundleIdentifier "$BUNDLE_ID"
plist_set_string_required "$APP_ROOT/Contents/Info.plist" CFBundleShortVersionString "$APP_VERSION"
plist_set_string_required "$APP_ROOT/Contents/Info.plist" CFBundleVersion "$APP_BUILD"
plist_set_string_required "$APP_ROOT/Contents/Info.plist" JTGitCommit "$BUILD_GIT_COMMIT"

echo "🚚 Copying binary"
cp "$BIN_PRIMARY" "$APP_ROOT/Contents/MacOS/$APP_EXECUTABLE"
chmod +x "$APP_ROOT/Contents/MacOS/$APP_EXECUTABLE"
# SwiftPM outputs ad-hoc signed binaries; the bundle is signed as a whole below.
/usr/bin/codesign --remove-signature "$APP_ROOT/Contents/MacOS/$APP_EXECUTABLE" 2>/dev/null || true

echo "🌐 Copying the page"
cp -R "$ROOT_DIR/hud/web/dist" "$APP_ROOT/Contents/Resources/web"

echo "🖱  Copying the cursor theme"
# The desktop driver shows JT's cursor from here.
mkdir -p "$APP_ROOT/Contents/Resources/cursor-themes"
cp "$SHELL_ROOT/Resources/cursor-themes/com.jtwingman.cursor.cua-theme" "$APP_ROOT/Contents/Resources/cursor-themes/"

echo "🚀 Copying the background agent"
# macOS runs the backend from this plist once JT.app registers it as a login item.
mkdir -p "$APP_ROOT/Contents/Library/LaunchAgents"
cp "$SHELL_ROOT/Resources/LaunchAgents/com.jtwingman.jt.backend.plist" "$APP_ROOT/Contents/Library/LaunchAgents/"

SWIFT_COMPAT_LIB="$(xcode-select -p)/Toolchains/XcodeDefault.xctoolchain/usr/lib/swift-6.2/macosx/libswiftCompatibilitySpan.dylib"
if /usr/bin/otool -L "$APP_ROOT/Contents/MacOS/$APP_EXECUTABLE" "$HELPER_DEST/jt-desktop" | grep -q "libswiftCompatibilitySpan.dylib"; then
  echo "📦 Copying Swift 6.2 compatibility libraries"
  if [ ! -f "$SWIFT_COMPAT_LIB" ]; then
    echo "ERROR: Swift compatibility library not found at $SWIFT_COMPAT_LIB" >&2
    exit 1
  fi
  cp "$SWIFT_COMPAT_LIB" "$APP_ROOT/Contents/Frameworks/"
  chmod +x "$APP_ROOT/Contents/Frameworks/libswiftCompatibilitySpan.dylib"
fi

running_packaged_app_pids() {
  command -v pgrep >/dev/null 2>&1 || return 0
  local app_binary="$1/Contents/MacOS/$APP_EXECUTABLE"
  local pid
  pgrep -x "$APP_EXECUTABLE" 2>/dev/null | while IFS= read -r pid; do
    [[ "$pid" =~ ^[0-9]+$ ]] || continue
    if command -v lsof >/dev/null 2>&1 &&
      lsof -a -p "$pid" -d txt -Fn 2>/dev/null | sed 's/^n//' | grep -Fx "$app_binary" >/dev/null; then
      printf '%s\n' "$pid"
      continue
    fi
    local command_line
    command_line="$(ps -p "$pid" -o command= 2>/dev/null || true)"
    if [[ "$command_line" == "$app_binary" || "$command_line" == "$app_binary "* ]]; then
      printf '%s\n' "$pid"
    fi
  done
}

stop_packaged_app_if_running() {
  local pids=()
  local pid
  while IFS= read -r pid; do
    [[ -n "$pid" ]] && pids+=("$pid")
  done < <(running_packaged_app_pids "$1")
  if [[ "${#pids[@]}" -eq 0 ]]; then
    return 0
  fi

  echo "⏹  Stopping packaged JT bundle (${pids[*]})"
  kill "${pids[@]}" 2>/dev/null || true
  for _ in $(seq 1 40); do
    local alive=0
    for pid in "${pids[@]}"; do
      if kill -0 "$pid" 2>/dev/null; then
        alive=1
      fi
    done
    [[ "$alive" == "0" ]] && return 0
    sleep 0.25
  done
  kill -KILL "${pids[@]}" 2>/dev/null || true
  for _ in $(seq 1 20); do
    local alive=0
    for pid in "${pids[@]}"; do
      if kill -0 "$pid" 2>/dev/null; then
        alive=1
      fi
    done
    [[ "$alive" == "0" ]] && return 0
    sleep 0.1
  done
  echo "ERROR: Packaged JT bundle did not exit: ${pids[*]}" >&2
  return 1
}

if [[ -n "${SIGN_IDENTITY:-}" ]]; then
  echo "🔏 Signing bundle with explicit SIGN_IDENTITY"
else
  echo "🔏 Signing bundle (auto-selecting signing identity)"
fi
"$ROOT_DIR/scripts/codesign-mac-app.sh" "$APP_ROOT"
codesign --verify --deep --strict "$APP_ROOT"

# Nothing touches the previous app until build, assembly and signing pass.
stop_packaged_app_if_running "$APP_DESTINATION"
replace_mac_app_bundle "$APP_ROOT" "$APP_DESTINATION"

echo "✅ Bundle ready at $APP_DESTINATION"

if [[ "${JT_INSTALL:-0}" == "1" ]]; then
  INSTALL_STAGE_DIR="$(mktemp -d "$(dirname "$INSTALL_DESTINATION")/.jt-install.XXXXXX")"
  /usr/bin/ditto "$APP_DESTINATION" "$INSTALL_STAGE_DIR/JT.app"
  codesign --verify --deep --strict "$INSTALL_STAGE_DIR/JT.app"
  stop_packaged_app_if_running "$INSTALL_DESTINATION"
  replace_mac_app_bundle "$INSTALL_STAGE_DIR/JT.app" "$INSTALL_DESTINATION"
  echo "✅ Installed at $INSTALL_DESTINATION"
fi
