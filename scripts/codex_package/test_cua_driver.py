#!/usr/bin/env python3

import hashlib
import io
import json
from pathlib import Path
import sys
import tarfile
import tempfile
import unittest
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from codex_package import dotslash
from codex_package.cua_driver import CUA_DRIVER_MANIFEST
from codex_package.cua_driver import fetch_cua_driver
from codex_package.dotslash import DotSlashArtifact
from codex_package.dotslash import artifact_for_target
from codex_package.targets import TARGET_SPECS

RELEASE = (
    "https://github.com/trycua/cua/releases/download/cua-driver-rs-v0.76.3/"
    "cua-driver-rs-0.76.3-darwin-universal-binary.tar.gz"
)


class CuaDriverTest(unittest.TestCase):
    def test_both_macs_carry_the_pinned_universal_executable(self) -> None:
        for target in ("aarch64-apple-darwin", "x86_64-apple-darwin"):
            with self.subTest(target=target):
                self.assertEqual(
                    artifact_for_target(
                        TARGET_SPECS[target],
                        CUA_DRIVER_MANIFEST,
                        artifact_label="cua-driver",
                    ),
                    DotSlashArtifact(
                        size=45647953,
                        digest="8539eea9a9986ae76a897b0ce0c274a922398c9eb0c49039c5c1fdd11b5860ab",
                        archive_format="tar.gz",
                        archive_member="cua-driver",
                        url=RELEASE,
                    ),
                )

    def test_the_driver_is_used_only_when_its_checksum_matches(self) -> None:
        spec = TARGET_SPECS["aarch64-apple-darwin"]
        with tempfile.TemporaryDirectory() as temp_dir:
            root = Path(temp_dir)
            archive = tarball(
                {"cua-driver": b"driver", "libcua_driver_sdk.dylib": b"sdk"}
            )
            manifest = root / "cua-driver"
            manifest.write_text(
                "#!/usr/bin/env dotslash\n\n"
                + json.dumps(
                    {
                        "name": "cua-driver",
                        "platforms": {
                            "macos-aarch64": {
                                "size": len(archive),
                                "hash": "sha256",
                                "digest": hashlib.sha256(archive).hexdigest(),
                                "format": "tar.gz",
                                "path": "cua-driver",
                                "providers": [{"url": RELEASE}],
                            }
                        },
                    }
                )
            )
            cache = root / "cache"

            def download(contents: bytes):
                def write(url: str, path: Path) -> None:
                    path.parent.mkdir(parents=True, exist_ok=True)
                    path.write_bytes(contents)

                return write

            with (
                mock.patch.object(dotslash, "default_cache_root", return_value=cache),
                mock.patch.object(dotslash, "download_archive", download(b"tampered")),
            ):
                with self.assertRaises(RuntimeError):
                    fetch_cua_driver(spec, manifest_path=manifest)
            with (
                mock.patch.object(dotslash, "default_cache_root", return_value=cache),
                mock.patch.object(dotslash, "download_archive", download(archive)),
            ):
                driver = fetch_cua_driver(spec, manifest_path=manifest)

            self.assertEqual(driver.read_bytes(), b"driver")
            self.assertTrue(driver.stat().st_mode & 0o111)


def tarball(files: dict[str, bytes]) -> bytes:
    buffer = io.BytesIO()
    with tarfile.open(fileobj=buffer, mode="w:gz") as archive:
        for name, contents in files.items():
            info = tarfile.TarInfo(name)
            info.size = len(contents)
            archive.addfile(info, io.BytesIO(contents))
    return buffer.getvalue()


if __name__ == "__main__":
    unittest.main()
