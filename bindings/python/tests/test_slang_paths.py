# SPDX-License-Identifier: Apache-2.0
import sys
import tempfile
import unittest
from pathlib import Path, PureWindowsPath

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / "scripts"))

from slang_paths import command_line, read_utf8, slang_path, write_utf8  # noqa: E402


class SlangPathTests(unittest.TestCase):
    def test_windows_paths_use_forward_slashes(self):
        path = PureWindowsPath(r"C:\some folder\tests\fixtures\top.sv")
        self.assertEqual(slang_path(path), "C:/some folder/tests/fixtures/top.sv")

    def test_driver_command_quotes_paths_with_spaces(self):
        path = PureWindowsPath(r"C:\some folder\tests\fixtures\top.sv")
        arguments = ["slang", slang_path(path), "--std=1800-2023", "-G", r"W=p::WIDE+4\'d1"]
        command = command_line(arguments)
        self.assertIn('"C:/some folder/tests/fixtures/top.sv"', command)
        self.assertIn(r"-G W=p::WIDE+4\'d1", command)

    def test_fixture_text_is_read_and_written_as_utf8(self):
        text = "// UTF-8: café 東京\nmodule top; endmodule\n"
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "café.sv"
            write_utf8(path, text)
            self.assertEqual(read_utf8(path), text)
            self.assertEqual(path.read_bytes(), text.encode("utf-8"))


if __name__ == "__main__":
    unittest.main()
