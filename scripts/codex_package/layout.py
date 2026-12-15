"""Canonical Codex package directory layout."""

import json
import shutil
import stat
from pathlib import Path

from .targets import PackageInputs
from .targets import PackageVariant
from .targets import TargetSpec


LAYOUT_VERSION = 1


def prepare_package_dir(package_dir: Path, *, force: bool) -> None:
    if package_dir.exists():
        if not package_dir.is_dir():
            raise RuntimeError(
                f"Package output exists and is not a directory: {package_dir}"
            )
        if any(package_dir.iterdir()):
            if not force:
                raise RuntimeError(
                    f"Package output directory is not empty: {package_dir}. "
                    "Pass --force to replace it."
                )
            shutil.rmtree(package_dir)

    package_dir.mkdir(parents=True, exist_ok=True)


def build_package_dir(
    package_dir: Path,
    version: str,
    variant: PackageVariant,
    spec: TargetSpec,
    inputs: PackageInputs,
) -> None:
    bin_dir = package_dir / "bin"
    resources_dir = package_dir / "codex-resources"
    path_dir = package_dir / "codex-path"
    bin_dir.mkdir()
    resources_dir.mkdir()
    path_dir.mkdir()

    entrypoint_name = variant.executable_stem
    copy_executable(
        inputs.entrypoint_bin,
        bin_dir / entrypoint_name,
    )
    copy_executable(
        inputs.code_mode_host_bin,
        bin_dir / "codex-code-mode-host",
    )
    copy_executable(
        inputs.rg_bin,
        path_dir / "rg",
    )
    # The backend finds the executor adapters JT carries in `executors` beside it.
    copy_executable(
        inputs.codex_acp_bin,
        bin_dir / "executors" / "codex-acp",
    )
    # The backend runs the desktop driver JT carries beside it for computer_use tasks.
    copy_executable(
        inputs.cua_driver_bin,
        bin_dir / "cua-driver",
    )
    # The backend runs the browser service JT carries in `browser` beside it.
    shutil.copytree(inputs.browser_service_dir, bin_dir / "browser", symlinks=True)
    copy_executable(
        inputs.pdfium_lib,
        resources_dir / "libpdfium.dylib",
    )

    metadata = {
        "layoutVersion": LAYOUT_VERSION,
        "version": version,
        "target": spec.target,
        "variant": variant.name,
        "entrypoint": f"bin/{entrypoint_name}",
        "resourcesDir": "codex-resources",
        "pathDir": "codex-path",
    }
    write_json(package_dir / "codex-package.json", metadata)


def validate_package_dir(
    package_dir: Path,
    variant: PackageVariant,
    spec: TargetSpec,
) -> None:
    required_dirs = [
        Path("bin"),
        Path("codex-resources"),
        Path("codex-path"),
    ]
    for relative_dir in required_dirs:
        path = package_dir / relative_dir
        if not path.is_dir():
            raise RuntimeError(f"Missing package directory: {relative_dir}")

    metadata_path = package_dir / "codex-package.json"
    if not metadata_path.is_file():
        raise RuntimeError("Missing package metadata: codex-package.json")

    with open(metadata_path, encoding="utf-8") as fh:
        metadata = json.load(fh)

    expected_metadata = {
        "layoutVersion": LAYOUT_VERSION,
        "target": spec.target,
        "variant": variant.name,
        "entrypoint": f"bin/{variant.executable_stem}",
        "resourcesDir": "codex-resources",
        "pathDir": "codex-path",
    }
    for key, expected in expected_metadata.items():
        actual = metadata.get(key)
        if actual != expected:
            raise RuntimeError(
                f"Invalid package metadata field {key!r}: expected {expected!r}, got {actual!r}"
            )

    required_files = [
        Path("bin") / variant.executable_stem,
        Path("bin") / "codex-code-mode-host",
        Path("bin") / "executors" / "codex-acp",
        Path("bin") / "cua-driver",
        Path("bin") / "browser" / "bin" / "node",
        Path("bin") / "browser" / "dist" / "main.js",
        Path("codex-path") / "rg",
        Path("codex-resources") / "libpdfium.dylib",
    ]
    executable_files = [
        path
        for path in required_files
        if path != Path("bin") / "browser" / "dist" / "main.js"
    ]

    for relative_file in required_files:
        path = package_dir / relative_file
        if not path.is_file():
            raise RuntimeError(f"Missing package file: {relative_file}")

    for relative_file in executable_files:
        path = package_dir / relative_file
        if not is_executable(path):
            raise RuntimeError(f"Package file is not executable: {relative_file}")


def copy_executable(src: Path, dest: Path) -> None:
    dest.parent.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(src, dest)
    mode = dest.stat().st_mode
    dest.chmod(mode | stat.S_IXUSR | stat.S_IXGRP | stat.S_IXOTH)


def write_json(path: Path, value: object) -> None:
    with open(path, "w", encoding="utf-8") as out:
        json.dump(value, out, indent=2)
        out.write("\n")


def is_executable(path: Path) -> bool:
    return bool(path.stat().st_mode & stat.S_IXUSR)
