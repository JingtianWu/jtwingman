"""Command-line interface for building Codex package directories."""

import argparse
import re
import tempfile
from pathlib import Path

from .archive import write_archive
from .cargo import build_source_binaries
from .layout import build_package_dir
from .layout import prepare_package_dir
from .layout import validate_package_dir
from .browser import resolve_browser_service_dir
from .executors import resolve_codex_acp_bin
from .cua_driver import resolve_cua_driver_bin
from .pdfium import resolve_pdfium_lib
from .ripgrep import resolve_rg_bin
from .targets import PACKAGE_VARIANTS
from .targets import TARGET_SPECS
from .targets import PackageInputs
from .targets import default_target
from .targets import resolve_input_path
from .version import read_workspace_version


# Release pipelines run this builder with system Python, so avoid new dependencies.
SEMVER_PATTERN = re.compile(
    r"(?P<major>0|[1-9][0-9]*)\."
    r"(?P<minor>0|[1-9][0-9]*)\."
    r"(?P<patch>0|[1-9][0-9]*)"
    r"(?:-(?P<prerelease>[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*))?"
    r"(?:\+[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?"
)


def parse_package_version(value: str) -> str:
    match = SEMVER_PATTERN.fullmatch(value)
    if match is not None:
        components = (match.group(name) for name in ("major", "minor", "patch"))
        prerelease = match.group("prerelease") or ""
        if all(int(component) <= 2**64 - 1 for component in components) and all(
            not (part.isdigit() and len(part) > 1 and part.startswith("0"))
            for part in prerelease.split(".")
        ):
            return value

    raise argparse.ArgumentTypeError(f"invalid semantic version: {value!r}")


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description="Build a canonical Codex package directory and optional archive.",
        formatter_class=argparse.ArgumentDefaultsHelpFormatter,
    )
    parser.add_argument(
        "--target",
        default=argparse.SUPPRESS,
        choices=sorted(TARGET_SPECS),
        help=(
            "Rust target triple for the package. Defaults to the release target "
            "for this host platform."
        ),
    )
    parser.add_argument(
        "--variant",
        choices=sorted(PACKAGE_VARIANTS),
        default="codex-app-server",
        help="Package variant to build.",
    )
    parser.add_argument(
        "--package-version",
        type=parse_package_version,
        default=read_workspace_version(),
        help="Semantic version to record in codex-package.json.",
    )
    parser.add_argument(
        "--package-dir",
        type=Path,
        default=argparse.SUPPRESS,
        help=(
            "Output directory to create as the package root. Defaults to a new temporary directory."
        ),
    )
    parser.add_argument(
        "--archive-output",
        type=Path,
        action="append",
        default=[],
        help=(
            "Optional archive output path. May be repeated. Supported suffixes: "
            ".tar.gz, .tgz, .tar.zst, .zip."
        ),
    )
    parser.add_argument(
        "--force",
        action="store_true",
        help="Replace an existing package directory or archive output.",
    )
    parser.add_argument(
        "--cargo",
        default="cargo",
        help="Cargo executable to use for source-built package artifacts.",
    )
    parser.add_argument(
        "--cargo-profile",
        default="dev-small",
        help=(
            "Cargo profile for source-built package artifacts. Use release for release packages."
        ),
    )
    parser.add_argument(
        "--entrypoint-bin",
        type=Path,
        help=(
            "Optional prebuilt entrypoint executable for the selected package "
            "variant. If omitted, the entrypoint is built with Cargo."
        ),
    )
    parser.add_argument(
        "--code-mode-host-bin",
        type=Path,
        help=(
            "Optional prebuilt codex-code-mode-host executable. If omitted, "
            "the host is built with Cargo."
        ),
    )
    parser.add_argument(
        "--rg-bin",
        type=Path,
        help=(
            "Optional local ripgrep executable override instead of fetching from "
            "scripts/codex_package/rg."
        ),
    )
    parser.add_argument(
        "--pdfium-lib",
        type=Path,
        help=(
            "Optional local libpdfium.dylib override instead of fetching from "
            "scripts/codex_package/pdfium."
        ),
    )
    parser.add_argument(
        "--cua-driver-bin",
        type=Path,
        help=(
            "Optional local cua-driver executable override instead of fetching from "
            "scripts/codex_package/cua-driver."
        ),
    )
    parser.add_argument(
        "--codex-acp-bin",
        type=Path,
        help=(
            "Optional prebuilt codex-acp executable instead of compiling its pinned "
            "npm package with bun."
        ),
    )
    parser.add_argument(
        "--browser-service-dir",
        type=Path,
        help=(
            "Optional prebuilt browser service folder (bin/node, dist/main.js and its "
            "node_modules) instead of building the browser/ package with its Node."
        ),
    )
    return parser.parse_args()


def main() -> int:
    args = parse_args()
    spec = TARGET_SPECS[getattr(args, "target", None) or default_target()]
    variant = PACKAGE_VARIANTS[args.variant]
    package_dir_arg = getattr(args, "package_dir", None)
    package_dir = (
        package_dir_arg.resolve()
        if package_dir_arg is not None
        else Path(tempfile.mkdtemp(prefix="codex-package-")).resolve()
    )

    source_outputs = build_source_binaries(
        spec,
        variant,
        cargo=args.cargo,
        profile=args.cargo_profile,
        entrypoint_bin=resolve_optional_input_path(
            args.entrypoint_bin,
            "prebuilt entrypoint executable",
            "--entrypoint-bin",
        ),
        code_mode_host_bin=resolve_optional_input_path(
            args.code_mode_host_bin,
            "prebuilt code-mode host executable",
            "--code-mode-host-bin",
        ),
    )
    inputs = PackageInputs(
        entrypoint_bin=source_outputs.entrypoint_bin,
        code_mode_host_bin=source_outputs.code_mode_host_bin,
        rg_bin=resolve_rg_bin(spec, args.rg_bin),
        pdfium_lib=resolve_pdfium_lib(spec, args.pdfium_lib),
        codex_acp_bin=resolve_codex_acp_bin(spec, args.codex_acp_bin),
        browser_service_dir=resolve_browser_service_dir(spec, args.browser_service_dir),
        cua_driver_bin=resolve_cua_driver_bin(spec, args.cua_driver_bin),
    )
    prepare_package_dir(package_dir, force=args.force)
    build_package_dir(package_dir, args.package_version, variant, spec, inputs)
    validate_package_dir(package_dir, variant, spec)

    for archive_output in args.archive_output:
        archive_path = archive_output.resolve()
        write_archive(package_dir, archive_path, force=args.force)
        print(f"Built Codex package archive at {archive_path}")

    print(f"Built Codex package directory at {package_dir}")
    return 0


def resolve_optional_input_path(
    explicit_path: Path | None,
    description: str,
    flag_name: str,
) -> Path | None:
    if explicit_path is None:
        return None

    return resolve_input_path(explicit_path, description, flag_name)
