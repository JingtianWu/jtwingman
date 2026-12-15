"""Build JT's browser service as JT carries it: the repo's `browser/` package bundled, with its
production packages installed beside it, and the official Node release it runs on, checked
against the release's published checksums."""

import platform
import shutil
import subprocess
import tarfile
from pathlib import Path

from .dotslash import default_cache_root
from .targets import REPO_ROOT
from .targets import TargetSpec
from .targets import is_executable
from .targets import normalize_machine
from .v8 import download_file
from .v8 import has_checksum

# The service needs Node 24.16 or later.
NODE_VERSION = "24.21.0"
NODE_DIST_URL = f"https://nodejs.org/dist/v{NODE_VERSION}"
NODE_PLATFORMS: dict[str, str] = {
    "aarch64-apple-darwin": "darwin-arm64",
    "x86_64-apple-darwin": "darwin-x64",
}
BROWSER_PACKAGE = "@jtwingman/browser"
# What the backend runs: the Node beside the service and the service's bundled entry.
SERVICE_NODE = Path("bin") / "node"
SERVICE_ENTRY = Path("dist") / "main.js"


def resolve_browser_service_dir(
    spec: TargetSpec, browser_service_dir: Path | None
) -> Path:
    if browser_service_dir is not None:
        path = browser_service_dir.resolve()
        validate_browser_service_dir(path)
        return path

    return build_browser_service(spec)


def validate_browser_service_dir(path: Path) -> None:
    node = path / SERVICE_NODE
    if not (path / SERVICE_ENTRY).is_file():
        raise RuntimeError(f"Browser service has no {SERVICE_ENTRY}: {path}")
    if not node.is_file() or not is_executable(node):
        raise RuntimeError(f"Browser service has no executable {SERVICE_NODE}: {path}")


def build_browser_service(spec: TargetSpec) -> Path:
    # The deploy installs the native packages of the machine it runs on.
    host = f"{normalize_machine(platform.machine())}-apple-darwin"
    if spec.target != host:
        raise RuntimeError(
            f"The browser service for {spec.target} must be built on that architecture; "
            "pass --browser-service-dir with one built there"
        )
    pnpm = shutil.which("pnpm")
    if pnpm is None:
        raise RuntimeError(
            "pnpm is required to build the browser service; install it or pass "
            "--browser-service-dir"
        )
    node = fetch_node(spec)
    dest = default_cache_root() / f"browser-service-node-{NODE_VERSION}" / spec.target
    if dest.exists():
        shutil.rmtree(dest)
    dest.parent.mkdir(parents=True, exist_ok=True)
    subprocess.run(
        [pnpm, "--filter", BROWSER_PACKAGE, "build"], cwd=REPO_ROOT, check=True
    )
    subprocess.run(
        [
            pnpm,
            "--filter",
            BROWSER_PACKAGE,
            "--config.inject-workspace-packages=true",
            "deploy",
            "--prod",
            str(dest),
        ],
        cwd=REPO_ROOT,
        check=True,
    )
    (dest / "pnpm-lock.yaml").unlink(missing_ok=True)
    (dest / SERVICE_NODE).parent.mkdir(parents=True, exist_ok=True)
    shutil.copy2(node, dest / SERVICE_NODE)
    shutil.copy2(node.parent / "LICENSE", dest / "bin" / "node-LICENSE")
    validate_browser_service_dir(dest)
    return dest


def fetch_node(spec: TargetSpec) -> Path:
    """The release's `node` for `spec`, with its LICENSE beside it."""
    release = f"node-v{NODE_VERSION}-{NODE_PLATFORMS[spec.target]}"
    cache_dir = default_cache_root() / f"node-{NODE_VERSION}"
    checksums = cache_dir / "SHASUMS256.txt"
    tarball = cache_dir / f"{release}.tar.xz"

    download_file(f"{NODE_DIST_URL}/{checksums.name}", checksums)
    expected = release_checksum(checksums.read_text(encoding="utf-8"), tarball.name)
    if not has_checksum(tarball, expected):
        tarball.unlink(missing_ok=True)
        download_file(f"{NODE_DIST_URL}/{tarball.name}", tarball)
        if not has_checksum(tarball, expected):
            tarball.unlink(missing_ok=True)
            raise RuntimeError(f"Node {tarball.name} failed its checksum check")

    dest_dir = cache_dir / spec.target
    dest_dir.mkdir(parents=True, exist_ok=True)
    with tarfile.open(tarball) as archive:
        for member, name in (
            (f"{release}/bin/node", "node"),
            (f"{release}/LICENSE", "LICENSE"),
        ):
            source = archive.extractfile(member)
            if source is None:
                raise RuntimeError(f"Node release has no {member}")
            with source, open(dest_dir / name, "wb") as out:
                shutil.copyfileobj(source, out)
    node = dest_dir / "node"
    node.chmod(0o755)
    return node


def release_checksum(checksums: str, filename: str) -> str:
    """The SHA-256 a Node release's `SHASUMS256.txt` lists for `filename`."""
    for line in checksums.splitlines():
        digest, _, name = line.partition("  ")
        if name == filename:
            return digest
    raise RuntimeError(f"Node's checksums do not list {filename}")
