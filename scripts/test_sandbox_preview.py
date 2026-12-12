"""私有 Xvfb 只读预览。默认纯离线，不打开显示或运行容器。"""

import os
from pathlib import Path
import struct
import tempfile
import unittest
from unittest.mock import patch

import sandbox_preview as preview


def frame():
    # 小端 Xvfb 24 位真彩、每像素 32 位。窗口名称和调色板不是像素。
    fields = (160, 7, 2, 24, 1280, 720, 0, 0, 32, 0, 32, 32, 5120, 4,
              0xff0000, 0xff00, 0xff, 8, 256, 256, 1280, 720, 0, 0, 0)
    return (struct.pack(">25I", *fields) + b"\x1b" * (60 + 256 * 12)
            + b"\x33\x22\x11\xff" * (1280 * 720 - 1) + b"\x03\x02\x01\n")


class Frame(unittest.TestCase):
    def test_fixed_format(self):
        self.assertEqual(preview.ppm(frame()), b"P6\n1280 720\n255\n"
                         + b"\x11\x22\x33" * (1280 * 720 - 1) + b"\x01\x02\x03")

    def test_corrupt_or_variable_length(self):
        data = bytearray(frame())
        for bad in (data[:-1], data + b"\x00", b"", b"P6\n1024 768\n"):
            with self.assertRaises(ValueError):
                preview.ppm(bad)
        for i in range(25):
            data[i * 4] ^= 1
            with self.subTest(field=i), self.assertRaises(ValueError):
                preview.ppm(data)
            data[i * 4] ^= 1


class File(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.guest = {}
        exec(preview.PIN + preview.READ, cls.guest)

    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.path = Path(folder.name) / "Xvfb_screen0"
        self.path.write_bytes(frame())

    def test_pin_unlinks_and_ignores_path_replacement(self):
        with self.guest["pin"](self.path) as source:
            self.assertFalse(self.path.exists())
            self.path.symlink_to("other")
            self.assertEqual(self.guest["stable_frame"](source), frame())

    def test_unsafe_path(self):
        original = self.path.rename(self.path.with_name("original"))
        for method in (lambda: self.path.symlink_to(original), lambda: os.mkfifo(self.path),
                       lambda: self.path.hardlink_to(original), lambda: self.path.touch()):
            method()
            with self.assertRaises((ValueError, OSError)):
                self.guest["pin"](self.path)
            self.path.unlink()
            self.assertEqual(original.read_bytes(), frame())

    def test_unstable_frame(self):
        data = frame()
        with self.guest["pin"](self.path) as source:
            with patch("os.pread", side_effect=[data, data[:-1] + b"x"]):
                with self.assertRaises(ValueError):
                    self.guest["stable_frame"](source)
            with patch("os.pread", return_value=data[:-1]):
                with self.assertRaises(ValueError):
                    self.guest["stable_frame"](source)
