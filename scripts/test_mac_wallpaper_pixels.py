"""用手工排布的两个平面校验 420v 样本判据，不接触系统桌面。"""

import contextlib
import io
from pathlib import Path
import runpy
import sys
import unittest
from unittest.mock import patch


SCRIPT = Path(__file__).with_name("mac_wallpaper_pixels.py")
# 8×4，左上壁纸、右上图标、左下 Dock、右下应用。图标刻意与壁纸同色。
ORIGINAL = bytes([80] * 16 + ([110] * 4 + [140] * 4) * 2 + [77, 91] * 4 + [92, 93, 94, 95, 96, 97, 98, 99])
MASKED = bytes(([16] * 4 + [80] * 4) * 2) + ORIGINAL[16:32] + bytes([128] * 4) + ORIGINAL[36:]
AREAS = ("--wallpaper 0 0 4 2 --icon 4 0 4 2 --dock 0 2 4 2 --window 4 2 4 2").split()


def flip(frame, index):
    changed = bytearray(frame)
    changed[index] ^= 1
    return bytes(changed)


class MacWallpaperPixels(unittest.TestCase):
    def check(self, status, data=ORIGINAL + MASKED + ORIGINAL, size="8 4", areas=AREAS):
        result = io.StringIO()
        stream = io.TextIOWrapper(io.BytesIO(data))
        with stream, patch.object(sys, "stdin", stream), patch.object(
            sys, "argv", [str(SCRIPT), *size.split(), *areas]
        ), contextlib.redirect_stdout(result), contextlib.redirect_stderr(result):
            with self.assertRaises(SystemExit) as exit_info:
                runpy.run_path(str(SCRIPT), run_name="__main__")
        self.assertEqual(exit_info.exception.code, status, result.getvalue())
        return result.getvalue()

    def test_only_wallpaper_changes(self):
        self.assertIn("PASS", self.check(0))

    def test_one_chroma_column(self):
        areas = "--wallpaper 0 0 2 2 --icon 0 2 2 2 --dock 0 4 2 2 --window 0 6 2 2"
        original = bytes([90] * 16 + [110, 120] * 4)
        black_top = bytes([16] * 4 + [90] * 12 + [128, 128] + [110, 120] * 3)
        self.check(0, original + black_top + original, "2 8", areas.split())

    def test_nonzero_origin_with_multiple_chroma_rows(self):
        # 在 8×8 画面里，(2, 2) 开始的 2×4 区域跨四行 Y、两行 CbCr。
        frame = bytes(range(96))
        rows = runpy.run_path(str(SCRIPT))["rows"]
        sample = b"".join(frame[span] for span, _ in rows(8, 8, (2, 2, 2, 4)))
        self.assertEqual(sample, bytes([18, 19, 26, 27, 34, 35, 42, 43, 74, 75, 82, 83]))

    def test_every_luma_and_chroma_byte_matters(self):
        for index in range(len(MASKED)):
            with self.subTest(index=index):
                self.check(1, ORIGINAL + flip(MASKED, index) + ORIGINAL)
        self.assertIn("wallpaper", self.check(1, ORIGINAL * 3))
        self.assertIn("dock", self.check(1, ORIGINAL + flip(MASKED, 40) + ORIGINAL))

    def test_adjacent_samples_in_reverse_order(self):
        areas = "--wallpaper 4 2 4 2 --icon 0 2 4 2 --dock 4 0 4 2 --window 0 0 4 2"
        self.assertIn("wallpaper", self.check(1, ORIGINAL * 3, areas=areas.split()))

    def test_unstable_or_black_reference_has_no_evidence(self):
        self.check(2, ORIGINAL + MASKED + flip(ORIGINAL, 47))
        self.check(2, MASKED * 3)
        black = bytes([16] * 32 + [128] * 16)
        self.check(2, black * 3)

    def test_exactly_three_packed_frames(self):
        self.check(2, ORIGINAL * 3 + b"x")
        self.check(2, ORIGINAL * 2 + ORIGINAL[:-1])

    def test_invalid_geometry_or_missing_region(self):
        for size in ("0 4", "8 -2", "7 4", "8 5", "8192 8192"):
            self.assertIn("宽高须为正偶数", self.check(2, size=size))
        self.assertIn("三帧", self.check(2, size="4096 2160"))
        for rect in ("1 0 4 2", "0 1 4 2", "0 0 3 2", "0 0 4 1", "0 0 0 2",
                     "0 0 4 -2", "-2 0 4 2", "0 -2 4 2", "6 0 4 2", "0 4 4 2"):
            message = self.check(2, areas=["--wallpaper", *rect.split(), *AREAS[5:]])
            self.assertRegex(message, "wallpaper 区域(为空或越界|须对齐)")
        self.check(2, areas=AREAS[:-5])
        self.check(2, areas=["--wall", *AREAS[1:]])
        self.check(2, areas=[*AREAS[:-4], "0", "2", "10", "2"])
        self.check(2, areas=[*AREAS[:-4], "2", "2", "4", "2"])
