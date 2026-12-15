#!/usr/bin/env python3
"""Run a nextest binary from a small directory for macOS proxy initialization."""

import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile


def main():
    executable = Path(sys.argv[1]).resolve(strict=True)
    # A sibling directory stays on the same filesystem, allowing a hard link
    # without copying large test binaries or changing their signed contents.
    with tempfile.TemporaryDirectory(
        prefix=".nextest-network-", dir=executable.parent
    ) as directory:
        linked_executable = Path(directory) / executable.name
        os.link(executable, linked_executable)
        if executable.parent.name == "deps":
            # Cargo binary lookup falls back to siblings in the profile directory.
            # Preserve those helpers/resources without exposing the large deps list
            # to CoreFoundation. Cleanup removes these links, never their targets.
            for sibling in executable.parent.parent.iterdir():
                if sibling.name not in ("deps", executable.name):
                    (Path(directory) / sibling.name).symlink_to(sibling)
        with subprocess.Popen([str(linked_executable), *sys.argv[2:]]) as process:
            # Nextest signals the whole process group, including the child.
            # Stay alive long enough to reap it and clean up our own directory.
            # Use handlers, not SIG_IGN, so child processes retain normal signals.
            for signum in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP):
                signal.signal(signum, lambda _signum, _frame: None)
            returncode = process.wait()

    if returncode < 0:
        signum = -returncode
        signal.signal(signum, signal.SIG_DFL)
        os.kill(os.getpid(), signum)
    return returncode


if __name__ == "__main__":
    sys.exit(main())
