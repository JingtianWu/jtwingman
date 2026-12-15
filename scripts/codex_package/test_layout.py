#!/usr/bin/env python3

from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from codex_package.layout import build_package_dir
from codex_package.layout import validate_package_dir
from codex_package.targets import PACKAGE_VARIANTS
from codex_package.targets import PackageInputs
from codex_package.targets import TARGET_SPECS


class PackageLayoutTest(unittest.TestCase):
    def test_macos_package_preserves_prebuilt_resource_binaries(self) -> None:
        for variant_name in ("codex-app-server",):
            for target in ("aarch64-apple-darwin", "x86_64-apple-darwin"):
                with self.subTest(variant=variant_name, target=target):
                    with tempfile.TemporaryDirectory() as temp_dir:
                        root = Path(temp_dir)
                        package_dir = root / "package"
                        package_dir.mkdir()
                        rg_bin = touch_executable(root / "signed-rg")
                        rg_bin.write_bytes(b"signed ripgrep binary")
                        pdfium_lib = touch_executable(root / "signed-libpdfium.dylib")
                        pdfium_lib.write_bytes(b"signed pdfium library")
                        cua_driver = touch_executable(root / "signed-cua-driver")
                        cua_driver.write_bytes(b"signed cua-driver binary")
                        variant = PACKAGE_VARIANTS[variant_name]
                        spec = TARGET_SPECS[target]
                        inputs = PackageInputs(
                            entrypoint_bin=touch_executable(
                                root / variant.executable_stem
                            ),
                            code_mode_host_bin=touch_executable(
                                root / "codex-code-mode-host"
                            ),
                            rg_bin=rg_bin,
                            pdfium_lib=pdfium_lib,
                            codex_acp_bin=touch_executable(root / "codex-acp"),
                            browser_service_dir=browser_service(root),
                            cua_driver_bin=cua_driver,
                        )

                        build_package_dir(package_dir, "1.2.3", variant, spec, inputs)
                        validate_package_dir(package_dir, variant, spec)

                        self.assertEqual(
                            {
                                "rg": (package_dir / "codex-path" / "rg").read_bytes(),
                                "pdfium": (
                                    package_dir / "codex-resources" / "libpdfium.dylib"
                                ).read_bytes(),
                                "cua-driver": (
                                    package_dir / "bin" / "cua-driver"
                                ).read_bytes(),
                            },
                            {
                                "rg": b"signed ripgrep binary",
                                "pdfium": b"signed pdfium library",
                                "cua-driver": b"signed cua-driver binary",
                            },
                        )

    def test_app_server_package_places_code_mode_host_beside_entrypoint(self) -> None:
        with tempfile.TemporaryDirectory() as temp_dir:
            root = Path(temp_dir)
            package_dir = root / "package"
            package_dir.mkdir()
            inputs = PackageInputs(
                entrypoint_bin=touch_executable(root / "codex-app-server"),
                code_mode_host_bin=touch_executable(root / "codex-code-mode-host"),
                rg_bin=touch_executable(root / "rg"),
                pdfium_lib=touch_executable(root / "libpdfium.dylib"),
                codex_acp_bin=touch_executable(root / "codex-acp"),
                browser_service_dir=browser_service(root),
                cua_driver_bin=touch_executable(root / "cua-driver"),
            )

            build_package_dir(
                package_dir,
                "1.2.3",
                PACKAGE_VARIANTS["codex-app-server"],
                TARGET_SPECS["x86_64-apple-darwin"],
                inputs,
            )
            validate_package_dir(
                package_dir,
                PACKAGE_VARIANTS["codex-app-server"],
                TARGET_SPECS["x86_64-apple-darwin"],
            )

            self.assertTrue((package_dir / "bin" / "codex-code-mode-host").is_file())
            self.assertTrue((package_dir / "bin" / "executors" / "codex-acp").is_file())
            self.assertEqual(
                (package_dir / "bin" / "browser" / "dist" / "main.js").read_text(),
                "service",
            )
            self.assertTrue(
                (
                    package_dir / "bin" / "browser" / "node_modules" / ".bin" / "tool"
                ).is_symlink()
            )


def browser_service(root: Path) -> Path:
    service = root / "browser-service"
    (service / "dist").mkdir(parents=True)
    (service / "dist" / "main.js").write_text("service")
    (service / "bin").mkdir()
    touch_executable(service / "bin" / "node")
    (service / "node_modules" / ".bin").mkdir(parents=True)
    (service / "node_modules" / ".bin" / "tool").symlink_to("../tool/cli.js")
    return service


def touch_executable(path: Path) -> Path:
    path.touch(mode=0o755)
    return path


if __name__ == "__main__":
    unittest.main()
