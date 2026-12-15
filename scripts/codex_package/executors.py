"""Build the executor adapters JT carries: Codex's `codex-acp`, compiled by bun from its npm
package as its own release bundles are, with JT's patch applied to the package's bundle."""

import base64
import hashlib
import shutil
import subprocess
import tarfile
import tempfile
from pathlib import Path

from .dotslash import default_cache_root
from .dotslash import download_archive
from .targets import TargetSpec
from .targets import resolve_input_path

CODEX_ACP_VERSION = "1.10.0"
CODEX_ACP_TARBALL = (
    "https://registry.npmjs.org/@agentclientprotocol/codex-acp/-/"
    f"codex-acp-{CODEX_ACP_VERSION}.tgz"
)
CODEX_ACP_INTEGRITY = "sha512-b4dDCPkH/GgHRb3JelXz4QdNirdoTjO3yYM1ImUJMxVXxgZLZMguEXNhZOH2G755UKzf6ZypiiC7UHe3fKgp2Q=="
# The npm package's single bundled entry point.
CODEX_ACP_ENTRY = "package/dist/index.js"
# JT's patch to that bundle, relative to the package's root: `_session/goal` `set` passes a
# goal's token budget to Codex, and the adapter says so.
CODEX_ACP_PATCH = (
    Path(__file__).parent / "patches" / f"codex-acp@{CODEX_ACP_VERSION}.patch"
)
BUN_TARGETS: dict[str, str] = {
    "aarch64-apple-darwin": "bun-darwin-arm64",
    "x86_64-apple-darwin": "bun-darwin-x64-baseline",
}


def resolve_codex_acp_bin(spec: TargetSpec, codex_acp_bin: Path | None) -> Path:
    if codex_acp_bin is not None:
        return resolve_input_path(
            codex_acp_bin, "codex-acp executable", "--codex-acp-bin"
        )

    return build_codex_acp(spec)


def build_codex_acp(spec: TargetSpec) -> Path:
    bun = shutil.which("bun")
    if bun is None:
        raise RuntimeError(
            "bun is required to build codex-acp; install it or pass --codex-acp-bin"
        )
    cache_dir = default_cache_root() / f"codex-acp-{CODEX_ACP_VERSION}"
    tarball = cache_dir / Path(CODEX_ACP_TARBALL).name
    if not integrity_matches(tarball, CODEX_ACP_INTEGRITY):
        download_archive(CODEX_ACP_TARBALL, tarball)
        if not integrity_matches(tarball, CODEX_ACP_INTEGRITY):
            tarball.unlink(missing_ok=True)
            raise RuntimeError(
                f"codex-acp {CODEX_ACP_VERSION} failed its integrity check"
            )

    dest = cache_dir / spec.target / "codex-acp"
    dest.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="codex-acp-") as work:
        entry = extract_entry(tarball, Path(work))
        patch_entry(Path(work))
        subprocess.run(
            [
                bun,
                "build",
                str(entry),
                "--compile",
                "--minify",
                f"--target={BUN_TARGETS[spec.target]}",
                "--outfile",
                str(dest),
            ],
            check=True,
        )
    return dest


def extract_entry(tarball: Path, work: Path) -> Path:
    """Extracts the package's bundle from `tarball` to `work`, where JT's patch finds it."""
    entry = work / "dist" / "index.js"
    entry.parent.mkdir(parents=True, exist_ok=True)
    with tarfile.open(tarball) as archive:
        source = archive.extractfile(CODEX_ACP_ENTRY)
        if source is None:
            raise RuntimeError(f"codex-acp package has no {CODEX_ACP_ENTRY}")
        with source, open(entry, "wb") as out:
            shutil.copyfileobj(source, out)
    return entry


def patch_entry(work: Path, patch: Path = CODEX_ACP_PATCH) -> None:
    """Applies `patch` to the package's bundle under `work`; one that does not apply fails the
    build."""
    if not patch.is_file():
        raise RuntimeError(f"no codex-acp patch at {patch}")
    subprocess.run(
        ["patch", "-p1", "--forward", "--batch", "-d", str(work), "-i", str(patch)],
        check=True,
    )


def integrity_matches(path: Path, integrity: str) -> bool:
    if not path.is_file():
        return False
    algorithm, _, expected = integrity.partition("-")
    digest = hashlib.new(algorithm, path.read_bytes()).digest()
    return base64.b64encode(digest).decode() == expected
