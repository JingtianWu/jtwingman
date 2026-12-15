#!/usr/bin/env python3

from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from codex_package.archive import resolve_zstd_command
from codex_package.archive import write_archive


class PackageArchiveTest(unittest.TestCase):
    def test_zip_preserves_browser_dependencies_and_executables(self) -> None:
        with tempfile.TemporaryDirectory() as temp_dir:
            root = Path(temp_dir)
            package = root / "package"
            service = package / "bin" / "browser"
            modules = service / "node_modules"
            dependency = modules / ".pnpm" / "example@1" / "node_modules" / "example"
            dependency.mkdir(parents=True)
            (dependency / "index.js").write_text("module.exports = 42;\n")
            (modules / "example").symlink_to(".pnpm/example@1/node_modules/example")
            (modules / ".bin").mkdir()
            (modules / ".bin" / "example").symlink_to("../example/index.js")
            (service / "bin").mkdir()
            (service / "bin" / "node").write_bytes(b"node binary")
            (service / "bin" / "node").chmod(0o755)

            archive = root / "package.zip"
            write_archive(package, archive, force=False)
            unpacked = root / "unpacked"
            subprocess.run(
                ["/usr/bin/unzip", "-q", str(archive), "-d", str(unpacked)],
                check=True,
            )

            restored = unpacked / "bin" / "browser"
            for relative_path in ("node_modules/example", "node_modules/.bin/example"):
                self.assertTrue((restored / relative_path).is_symlink())
                self.assertEqual(
                    (restored / relative_path).readlink(),
                    (service / relative_path).readlink(),
                )
            self.assertEqual(
                (restored / "node_modules/.bin/example").read_text(),
                "module.exports = 42;\n",
            )
            self.assertEqual((restored / "bin/node").read_bytes(), b"node binary")
            self.assertEqual((restored / "bin/node").stat().st_mode & 0o777, 0o755)


class ResolveZstdCommandTest(unittest.TestCase):
    def test_prefers_zstd_from_path(self) -> None:
        def which(name: str) -> str | None:
            return {"zstd": "/usr/bin/zstd"}.get(name)

        self.assertEqual(resolve_zstd_command(which=which), ["/usr/bin/zstd"])

    def test_errors_when_zstd_is_unavailable(self) -> None:
        with self.assertRaisesRegex(RuntimeError, "zstd is required"):
            resolve_zstd_command(which=lambda _name: None)


if __name__ == "__main__":
    unittest.main()
