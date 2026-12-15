"""Fetch cua-driver, the desktop driver JT's computer_use tasks run, from its DotSlash manifest:
the 0.76.3 release's bare universal executable, checked against its pinned checksum."""

from pathlib import Path

from .dotslash import fetch_dotslash_executable
from .targets import TargetSpec, resolve_input_path

CUA_DRIVER_MANIFEST = Path(__file__).with_name("cua-driver")


def resolve_cua_driver_bin(spec: TargetSpec, cua_driver_bin: Path | None) -> Path:
    if cua_driver_bin is not None:
        return resolve_input_path(
            cua_driver_bin, "cua-driver executable", "--cua-driver-bin"
        )

    return fetch_cua_driver(spec)


def fetch_cua_driver(
    spec: TargetSpec,
    *,
    manifest_path: Path = CUA_DRIVER_MANIFEST,
) -> Path:
    cua_driver_bin = fetch_dotslash_executable(
        spec,
        manifest_path=manifest_path,
        artifact_label="cua-driver",
        cache_key=f"{spec.target}-cua-driver",
        dest_name="cua-driver",
    )
    if cua_driver_bin is None:
        raise AssertionError("cua-driver is required for all package targets")
    return cua_driver_bin
