"""Fetch PDFium from the DotSlash manifest used by the package builder."""

from pathlib import Path

from .dotslash import fetch_dotslash_executable
from .targets import TargetSpec

PDFIUM_MANIFEST = Path(__file__).with_name("pdfium")


def resolve_pdfium_lib(spec: TargetSpec, pdfium_lib: Path | None) -> Path:
    if pdfium_lib is not None:
        path = pdfium_lib.resolve()
        if not path.is_file():
            raise RuntimeError(f"PDFium library does not exist: {path}")
        return path

    return fetch_pdfium(spec)


def fetch_pdfium(
    spec: TargetSpec,
    *,
    manifest_path: Path = PDFIUM_MANIFEST,
) -> Path:
    pdfium_lib = fetch_dotslash_executable(
        spec,
        manifest_path=manifest_path,
        artifact_label="PDFium",
        cache_key=f"{spec.target}-pdfium",
        dest_name="libpdfium.dylib",
    )
    if pdfium_lib is None:
        raise AssertionError("PDFium is required for all package targets")
    return pdfium_lib
