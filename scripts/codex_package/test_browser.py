#!/usr/bin/env python3

import hashlib
import io
from pathlib import Path
import sys
import tarfile
import tempfile
import unittest
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from codex_package import browser
from codex_package.browser import NODE_VERSION
from codex_package.browser import release_checksum
from codex_package.browser import resolve_browser_service_dir
from codex_package.targets import TARGET_SPECS


class BrowserServiceTest(unittest.TestCase):
    def test_the_release_checksum_is_read_for_the_exact_file(self) -> None:
        checksums = (
            "aaaa  node-v24.21.0-darwin-arm64.tar.gz\n"
            "bbbb  node-v24.21.0-darwin-arm64.tar.xz\n"
        )

        self.assertEqual(
            release_checksum(checksums, "node-v24.21.0-darwin-arm64.tar.xz"), "bbbb"
        )
        with self.assertRaises(RuntimeError):
            release_checksum(checksums, "node-v24.21.0-darwin-x64.tar.xz")

    def test_a_prebuilt_service_is_used_only_with_its_node_and_entry(self) -> None:
        with tempfile.TemporaryDirectory() as temp_dir:
            service = Path(temp_dir)
            spec = TARGET_SPECS["x86_64-apple-darwin"]
            with self.assertRaises(RuntimeError):
                resolve_browser_service_dir(spec, service)

            (service / "dist").mkdir()
            (service / "dist" / "main.js").write_text("service")
            (service / "bin").mkdir()
            (service / "bin" / "node").touch(mode=0o755)

            self.assertEqual(
                resolve_browser_service_dir(spec, service), service.resolve()
            )

    def test_node_is_kept_only_when_it_matches_the_release_checksum(self) -> None:
        spec = TARGET_SPECS["aarch64-apple-darwin"]
        release = f"node-v{NODE_VERSION}-darwin-arm64"
        tarball = node_tarball(release)
        tarball_name = f"{release}.tar.xz"

        def serve(published: bytes):
            def download(url: str, dest: Path) -> None:
                dest.parent.mkdir(parents=True, exist_ok=True)
                if url.endswith("SHASUMS256.txt"):
                    digest = hashlib.sha256(published).hexdigest()
                    dest.write_text(f"{digest}  {tarball_name}\n")
                else:
                    dest.write_bytes(tarball)

            return download

        with tempfile.TemporaryDirectory() as temp_dir:
            cache = Path(temp_dir)
            with (
                mock.patch.object(browser, "default_cache_root", return_value=cache),
                mock.patch.object(browser, "download_file", serve(tarball)),
            ):
                node = browser.fetch_node(spec)
                self.assertEqual(node.read_bytes(), b"node binary")
                self.assertEqual((node.parent / "LICENSE").read_text(), "MIT")

            with (
                mock.patch.object(browser, "default_cache_root", return_value=cache),
                mock.patch.object(browser, "download_file", serve(b"another release")),
            ):
                with self.assertRaises(RuntimeError):
                    browser.fetch_node(spec)
                self.assertFalse(
                    (cache / f"node-{NODE_VERSION}" / tarball_name).exists()
                )

    def test_the_service_is_built_only_for_the_host_architecture(self) -> None:
        with mock.patch.object(browser.platform, "machine", return_value="arm64"):
            with self.assertRaises(RuntimeError):
                browser.build_browser_service(TARGET_SPECS["x86_64-apple-darwin"])


def node_tarball(release: str) -> bytes:
    buffer = io.BytesIO()
    with tarfile.open(fileobj=buffer, mode="w:xz") as archive:
        for name, data in (
            (f"{release}/bin/node", b"node binary"),
            (f"{release}/LICENSE", b"MIT"),
        ):
            info = tarfile.TarInfo(name)
            info.size = len(data)
            archive.addfile(info, io.BytesIO(data))
    return buffer.getvalue()


if __name__ == "__main__":
    unittest.main()
