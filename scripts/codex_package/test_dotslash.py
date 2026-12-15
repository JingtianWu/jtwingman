import io
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from codex_package import dotslash


class Response(io.BytesIO):
    def __init__(self, body: bytes, length: int) -> None:
        super().__init__(body)
        self.headers = {"Content-Length": str(length)}


class DownloadArchiveTest(unittest.TestCase):
    def test_a_download_cut_short_is_tried_again(self) -> None:
        with tempfile.TemporaryDirectory() as folder:
            archive = Path(folder) / "archive.tar.gz"
            answers = [Response(b"who", 5), Response(b"whole", 5)]
            with mock.patch.object(dotslash, "urlopen", side_effect=answers):
                dotslash.download_archive("https://example.com/a", archive)
            self.assertEqual(archive.read_bytes(), b"whole")

    def test_a_download_always_cut_short_leaves_no_file(self) -> None:
        with tempfile.TemporaryDirectory() as folder:
            archive = Path(folder) / "archive.tar.gz"
            answers = [Response(b"who", 5) for _ in range(dotslash.DOWNLOAD_TRIES)]
            with mock.patch.object(dotslash, "urlopen", side_effect=answers):
                with self.assertRaises(OSError):
                    dotslash.download_archive("https://example.com/a", archive)
            self.assertEqual(list(Path(folder).iterdir()), [])


if __name__ == "__main__":
    unittest.main()
