"""不需要会话或桌面。只在有本地探针依赖时运行最后一组真实 H.264 测试。"""
import contextlib
import csv
import ctypes
import io
import importlib.util
import math
import platform
import struct
import unittest
from unittest.mock import patch
import zlib

import sys
from pathlib import Path

sys.path.append(str(Path(__file__).resolve().parent))
import idr_envelope as lab


def installed():
    if platform.machine() != "x86_64" or platform.system() != "Linux":
        return False
    try:
        ctypes.CDLL("libopenh264.so.8")
    except OSError:
        return False
    return True


class Envelope(unittest.TestCase):
    def test_wire_counts_the_common_header_and_each_fragment(self):
        self.assertEqual(lab.wire(1156), 1162 + 32)
        self.assertEqual(lab.wire(1157), 1163 + 64)
        self.assertEqual(lab.wire(53478), 54988)

    def test_keep_original_unless_strictly_smaller_and_eligible(self):
        self.assertEqual(lab.choose(66, 1200, 1199), 1199)
        self.assertEqual(lab.choose(66, 1200, 1201), 1200)
        self.assertEqual(lab.choose(77, 1200, 700), 1200)
        self.assertEqual(lab.choose(100, 1200, 700), 1200)

    def test_exact_bytes_and_overhead(self):
        data = bytes(range(256)) * 30
        stored = lab.pack(data)
        self.assertEqual(len(stored), 8 + len(zlib.compress(data, 6)))
        self.assertEqual(lab.unpack(stored), data)
        for item in (b"", b"A" * (8 * 1024 * 1024 - 5)):
            with self.assertRaises(ValueError):
                lab.pack(item)

    def test_bounds_checksum_and_exactly_one_stream(self):
        data = b"X" * 4096
        valid = lab.pack(data)
        for packet in (b"", valid[:7], b"BAD!" + valid[4:], valid[:-1], valid + b"!",
                       valid + valid[8:], valid[:-1] + bytes([valid[-1] ^ 1])):
            with self.assertRaises(ValueError):
                lab.unpack(packet)
        for size in (0, 1, len(data) - 1, len(data) + 1, 8 * 1024 * 1024, 2**32 - 1):
            with self.assertRaises(ValueError):
                lab.unpack(valid[:4] + struct.pack(">I", size) + valid[8:])

    def test_one_byte_and_last_legal_size(self):
        for data in (b"A", bytes(8 * 1024 * 1024 - 6)):
            self.assertEqual(lab.unpack(lab.pack(data)), data)
        prefix = lab.pack(b"A")[:8]
        with self.assertRaisesRegex(ValueError, "外封长度"):
            lab.unpack(prefix)
        with self.assertRaisesRegex(ValueError, "标记"):
            lab.unpack(prefix[:4] + bytes(4) + zlib.compress(b""))
        with self.assertRaisesRegex(ValueError, "标记"):
            lab.unpack(bytes(lab.MAX_PACKET))
        with self.assertRaisesRegex(ValueError, "外封长度"):
            lab.unpack(bytes(lab.MAX_PACKET + 1))

    def test_cutoff_is_not_display_rounding(self):
        self.assertTrue(lab.sharp(38.0))
        for score in (math.nextafter(38.0, 0), math.nan, math.inf, -math.inf):
            self.assertFalse(lab.sharp(score))


@unittest.skipUnless(
    installed()
    and all(importlib.util.find_spec(package) for package in ("numpy", "PIL")),
    "需要 Linux x86_64 的 OpenH264 2.6.0、NumPy 与 Pillow",
)
class RealIDR(unittest.TestCase):
    def test_colored_stripes_two_independent_decodes(self):
        import numpy as np
        rgb = np.zeros((96, 160, 3), dtype=np.uint8)
        rgb[:, ::2] = [255, 32, 32]
        rgb[:, 1::2] = [32, 255, 32]
        for profile in (66, 77):
            row = lab.measure("stripes", rgb, profile, 1)
            self.assertGreaterEqual(row["db"], 38)
            self.assertEqual(row["profile"], profile)
            self.assertEqual(row["raw_wire"], lab.wire(row["idr"]))
            self.assertEqual(row["zip_wire"], lab.wire(row["wrapped"]))
            self.assertEqual(row["chosen"], lab.choose(profile, row["raw_wire"], row["zip_wire"]))

    def test_invalid_pitch_and_frame_type(self):
        import numpy as np
        import idr_probe_codec as codec
        yuv = codec.planes(np.zeros((64, 64, 3), np.uint8))
        for broken in (yuv[:2], (yuv[0][:, ::-1], *yuv[1:]), (yuv[0], yuv[1][:-1], yuv[2])):
            with self.assertRaises(ValueError):
                codec.encode(broken, 66, 25)
        for profile, qp in ((100, 25), (66, 40)):
            with self.assertRaises(ValueError):
                codec.encode(yuv, profile, qp)
        encoded = codec.encode(yuv, 66, 25)
        with self.assertRaises(ValueError):
            codec.decode(encoded, (32, 32))
        for data in (b"", encoded + encoded, encoded.replace(b"\x67\x42", b"\x67\x4d", 1)):
            with self.assertRaises(ValueError):
                codec.check_layout(data, 66)

    def test_repo_csv_includes_both_profiles_and_the_counterexample(self):
        stream = io.StringIO()
        with patch.object(sys, "argv", ["idr_envelope.py"]), contextlib.redirect_stdout(stream):
            lab.main()
        rows = list(csv.DictReader(io.StringIO(stream.getvalue())))
        self.assertEqual([(r["sample"], r["profile"]) for r in rows],
                         [(name, p) for name in ("console", "icons") for p in ("66", "77")])
        for r in rows:
            self.assertGreaterEqual(float(r["db"]), 38)
            self.assertLessEqual(int(r["chosen"]), int(r["raw_wire"]))
            if r["profile"] == "77":
                self.assertEqual(r["chosen"], r["raw_wire"])
            else:
                self.assertLess(int(r["chosen"]), int(r["raw_wire"]))

    def test_dimensions_and_limited_range(self):
        import numpy as np
        import idr_probe_codec as codec
        black = np.zeros((32, 32, 3), dtype=np.uint8)
        y, u, v = codec.planes(black)
        self.assertTrue((y == 16).all() and (u == 128).all() and (v == 128).all())
        self.assertTrue((codec.display((y, u, v)) == 0).all())
        self.assertTrue((codec.display((y + 219, u, v)) == 255).all())
        for invalid in (black[:, :-1], black[:-1], black[:0], black[:, :, :2]):
            with self.assertRaises(ValueError):
                codec.planes(invalid)


if __name__ == "__main__":
    unittest.main()
