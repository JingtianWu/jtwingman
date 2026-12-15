"""Check that the nextest wrapper preserves execution and failure reporting."""

import json
import os
from pathlib import Path
import selectors
import signal
import subprocess
import sys
import tempfile
import unittest


WRAPPER = Path(__file__).with_name("macos-network-test.py")


@unittest.skipUnless(sys.platform == "darwin", "macOS nextest wrapper")
class MacosNetworkTest(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        self.addCleanup(self.directory.cleanup)
        self.root = Path(self.directory.name)
        self.executable = self.root / "test-binary"
        self.executable.write_text(
            f"#!{sys.executable}\n"
            "import json, os, signal, sys\n"
            "print(json.dumps({\n"
            "    'executable': sys.argv[0], 'arguments': sys.argv[1:],\n"
            "    'cwd': os.getcwd(), 'marker': os.environ['WRAPPER_TEST_MARKER'],\n"
            "    'inode': os.stat(sys.argv[0]).st_ino,\n"
            "}), flush=True)\n"
            "print('test stderr', file=sys.stderr, flush=True)\n"
            "if sys.argv[1] == 'wait':\n"
            "    signal.pause()\n"
            "elif sys.argv[1] == 'signal':\n"
            "    os.kill(os.getpid(), signal.SIGTERM)\n"
            "else:\n"
            "    sys.exit(int(sys.argv[1]))\n"
        )
        self.executable.chmod(0o755)
        self.environment = {**os.environ, "WRAPPER_TEST_MARKER": "kept"}

    def test_preserves_arguments_environment_directory_and_exit_status(self):
        for code in (0, 42):
            with self.subTest(code=code):
                arguments = [str(code), "a spaced argument", "--exact", "test_name"]
                result = subprocess.run(
                    [sys.executable, str(WRAPPER), str(self.executable), *arguments],
                    cwd=self.root,
                    env=self.environment,
                    capture_output=True,
                    text=True,
                    timeout=10,
                )
                self.assertEqual(result.returncode, code, result.stderr)
                output = json.loads(result.stdout)
                linked_executable = Path(output.pop("executable"))
                self.assertEqual(
                    output,
                    {
                        "arguments": arguments,
                        "cwd": str(self.root.resolve()),
                        "marker": "kept",
                        "inode": self.executable.stat().st_ino,
                    },
                )
                self.assertEqual(result.stderr, "test stderr\n")
                self.assertNotEqual(linked_executable, self.executable)
                self.assertFalse(linked_executable.parent.exists())
                self.assertTrue(self.executable.exists())

    def test_preserves_child_signal_and_cleans_up(self):
        result = subprocess.run(
            [sys.executable, str(WRAPPER), str(self.executable), "signal"],
            env=self.environment,
            capture_output=True,
            text=True,
            timeout=10,
        )
        self.assertEqual(result.returncode, -signal.SIGTERM, result.stderr)
        self.assertFalse(Path(json.loads(result.stdout)["executable"]).parent.exists())

    def test_cargo_profile_helpers_and_resources_remain_available(self):
        profile = self.root / "debug"
        deps = profile / "deps"
        deps.mkdir(parents=True)
        helper = profile / "helper"
        helper.write_text(f"#!{sys.executable}\nprint('helper ran')\n")
        helper.chmod(0o755)
        resource = profile / "resource.txt"
        resource.write_text("resource contents")
        (deps / "unrelated-build-artifact").write_text("keep")
        executable = deps / "cargo-test"
        executable.write_text(
            f"#!{sys.executable}\n"
            "import json, subprocess, sys\nfrom pathlib import Path\n"
            "root = Path(sys.argv[0]).parent\n"
            "print(json.dumps({'root': str(root),\n"
            " 'helper': subprocess.check_output([str(root / 'helper')], text=True),\n"
            " 'resource': (root / 'resource.txt').read_text(),\n"
            " 'deps_visible': (root / 'deps').exists()}))\n"
        )
        executable.chmod(0o755)
        result = subprocess.run(
            [sys.executable, str(WRAPPER), str(executable)],
            capture_output=True,
            text=True,
            timeout=10,
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        output = json.loads(result.stdout)
        temporary_root = Path(output.pop("root"))
        self.assertEqual(
            output,
            {
                "helper": "helper ran\n",
                "resource": "resource contents",
                "deps_visible": False,
            },
        )
        self.assertFalse(temporary_root.exists())
        self.assertEqual(resource.read_text(), "resource contents")
        self.assertTrue(helper.exists())
        self.assertEqual((deps / "unrelated-build-artifact").read_text(), "keep")

    def test_nextest_group_cancellation_reaps_child_and_cleans_up(self):
        with subprocess.Popen(
            [sys.executable, str(WRAPPER), str(self.executable), "wait"],
            env=self.environment,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            start_new_session=True,
        ) as process:
            try:
                # The child reports its location before waiting for cancellation.
                with selectors.DefaultSelector() as selector:
                    selector.register(process.stdout, selectors.EVENT_READ)
                    self.assertTrue(selector.select(timeout=10), "child did not start")
                output = json.loads(process.stdout.readline())
                os.killpg(process.pid, signal.SIGTERM)
                _, stderr = process.communicate(timeout=10)
                self.assertEqual(process.returncode, -signal.SIGTERM, stderr)
                self.assertFalse(Path(output["executable"]).parent.exists())
            finally:
                if process.poll() is None:
                    os.killpg(process.pid, signal.SIGKILL)
                    process.wait()


if __name__ == "__main__":
    unittest.main()
