#!/usr/bin/env python3

import base64
import hashlib
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from codex_package.dotslash import default_cache_root
from codex_package.executors import CODEX_ACP_INTEGRITY
from codex_package.executors import CODEX_ACP_PATCH
from codex_package.executors import CODEX_ACP_TARBALL
from codex_package.executors import CODEX_ACP_VERSION
from codex_package.executors import extract_entry
from codex_package.executors import integrity_matches
from codex_package.executors import patch_entry
from codex_package.executors import resolve_codex_acp_bin
from codex_package.targets import TARGET_SPECS


class ExecutorAdapterTest(unittest.TestCase):
    def test_a_tarball_is_kept_only_when_its_npm_integrity_matches(self) -> None:
        with tempfile.TemporaryDirectory() as temp_dir:
            tarball = Path(temp_dir) / "codex-acp.tgz"
            tarball.write_bytes(b"package")
            integrity = (
                "sha512-"
                + base64.b64encode(hashlib.sha512(b"package").digest()).decode()
            )

            self.assertEqual(
                (
                    integrity_matches(tarball, integrity),
                    integrity_matches(tarball, "sha512-" + "A" * 88),
                    integrity_matches(Path(temp_dir) / "missing.tgz", integrity),
                ),
                (True, False, False),
            )

    def test_a_prebuilt_adapter_is_used_as_given(self) -> None:
        with tempfile.TemporaryDirectory() as temp_dir:
            adapter = Path(temp_dir) / "codex-acp"
            adapter.touch(mode=0o755)

            self.assertEqual(
                resolve_codex_acp_bin(TARGET_SPECS["aarch64-apple-darwin"], adapter),
                adapter.resolve(),
            )

    def test_the_patch_is_for_the_pinned_version(self) -> None:
        self.assertEqual(
            (CODEX_ACP_PATCH.name, CODEX_ACP_PATCH.is_file()),
            (f"codex-acp@{CODEX_ACP_VERSION}.patch", True),
        )

    def test_a_patch_that_does_not_apply_fails_the_build(self) -> None:
        with tempfile.TemporaryDirectory() as temp_dir:
            work = Path(temp_dir) / "work"
            (work / "dist").mkdir(parents=True)
            entry = work / "dist" / "index.js"
            patch = Path(temp_dir) / "fixture.patch"
            patch.write_text(
                "--- a/dist/index.js\n"
                "+++ b/dist/index.js\n"
                "@@ -1,2 +1,2 @@\n"
                " const a = 1;\n"
                "-const b = 2;\n"
                "+const b = 3;\n"
            )
            entry.write_text("const a = 1;\nconst b = 2;\n")
            patch_entry(work, patch)
            patched = entry.read_text()

            entry.write_text("const a = 1;\nconst c = 2;\n")
            with self.assertRaises(subprocess.CalledProcessError):
                patch_entry(work, patch)

            self.assertEqual(patched, "const a = 1;\nconst b = 3;\n")

    def test_the_patch_publishes_the_goal_after_a_turn_inside_set(self) -> None:
        added = [
            line[1:].strip()
            for line in CODEX_ACP_PATCH.read_text().splitlines()
            if line.startswith("+") and not line.startswith("+++")
        ]
        publish = "await this.publishCurrentGoalBestEffort(sessionState, sessionGeneration, true);"

        self.assertEqual(
            (
                "tokenBudget: true" in added,
                "methodRequest.params.tokenBudget" in added,
                "} else if (turnCompleted !== null) {" in added,
                publish in added,
            ),
            (True, True, True, True),
        )

    def test_the_patched_bundle_sets_a_budget_and_publishes_after_a_turn_inside_set(
        self,
    ) -> None:
        tarball = (
            default_cache_root()
            / f"codex-acp-{CODEX_ACP_VERSION}"
            / Path(CODEX_ACP_TARBALL).name
        )
        if not integrity_matches(tarball, CODEX_ACP_INTEGRITY):
            self.skipTest(f"no cached codex-acp {CODEX_ACP_VERSION} package")
        with tempfile.TemporaryDirectory() as temp_dir:
            work = Path(temp_dir)
            entry = extract_entry(tarball, work)
            patch_entry(work)
            bundle = entry.read_text()
        start = bundle.index('if (methodRequest.params.action === "set") {')
        end = bundle.index(
            '} else if (methodRequest.params.action === "pause") {', start
        )
        set_handler = bundle[start:end]

        self.assertEqual(
            (
                "methodRequest.params.tokenBudget" in set_handler,
                "} else if (turnCompleted !== null) {" in set_handler,
                "this.publishCurrentGoalBestEffort(sessionState, sessionGeneration, true)"
                in set_handler,
                "tokenBudget: true" in bundle,
            ),
            (True, True, True, True),
        )

    def test_the_patched_bundle_publishes_after_a_turn_inside_resume(self) -> None:
        tarball = (
            default_cache_root()
            / f"codex-acp-{CODEX_ACP_VERSION}"
            / Path(CODEX_ACP_TARBALL).name
        )
        if not integrity_matches(tarball, CODEX_ACP_INTEGRITY):
            self.skipTest(f"no cached codex-acp {CODEX_ACP_VERSION} package")
        with tempfile.TemporaryDirectory() as temp_dir:
            work = Path(temp_dir)
            entry = extract_entry(tarball, work)
            patch_entry(work)
            bundle = entry.read_text()
        start = bundle.index('} else if (methodRequest.params.action === "resume") {')
        end = bundle.index(
            '} else if (methodRequest.params.action === "clear") {', start
        )
        resume_handler = bundle[start:end]
        added = [
            line[1:].strip()
            for line in CODEX_ACP_PATCH.read_text().splitlines()
            if line.startswith("+") and not line.startswith("+++")
        ]
        publish = "await this.publishCurrentGoalBestEffort(sessionState, sessionGeneration, true);"

        self.assertEqual(
            (
                "} else if (turnCompleted !== null) {" in resume_handler,
                "this.publishCurrentGoalBestEffort(sessionState, sessionGeneration, true)"
                in resume_handler,
                added.count(publish),
            ),
            (True, True, 2),
        )


if __name__ == "__main__":
    unittest.main()
