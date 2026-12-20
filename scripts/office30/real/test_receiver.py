"""Offline receiver replay regression tests."""
from pathlib import Path
import lzma
import sys
import tempfile
from types import SimpleNamespace
import unittest
import struct
import zlib

sys.path.insert(0, str(Path(__file__).resolve().parent))
import receiver as r  # noqa: E402


class Receiver(unittest.TestCase):
    def test_wall_clock_silence_and_non_handoff(self):
        events = [r.Event(10, 1, 1, 5, 2, 10), r.Event(100, 2, 0, 2, 0, 0),
                  r.Event(2_000_010, 3, 1, 4, 1, 40)]
        row = r.session("P0001", events, 4_000_000, 1, 1)
        self.assertEqual(row["handoff_wall_fps"], 0.5)
        self.assertEqual(row["handoff_gap_p95_ms"], 2000)
        self.assertEqual(row["no_handoff"], 1)
        self.assertEqual(row["motion_verdict"], "unknown")
        self.assertIsNone(row["serial_frames"])
        self.assertEqual(row["actual_display"], "unknown")

    def test_sink_time_precedes_projection(self):
        event = r.Event(16_000, 1, 1, 2_000, 2_000, 10_000)
        row = r.session("P0001", [event], 30_000, 1, 1)
        self.assertEqual(row["handoff_first_ms"], 16.0)
        self.assertEqual(row["completion_first_ms"], 18.0)
        self.assertEqual(row["project60_frames"], 0)
        self.assertEqual(row["outside60"], 1)

    def test_refresh_boundary(self):
        self.assertEqual(r.projection([1, 9000, 16_667, 49_500], 40_000),
                         ([16_667, 33_334], 1, 1))
        self.assertIsNone(r.cadence([0], 1)["gap_p95_ms"])

    def test_serial_service_preserves_recorded_order(self):
        rows = [r.Event(10, 1, 0, 5, 0, 8), r.Event(20, 2, 1, 4, 1, 19)]
        waits, times = r.serial(rows, 2)
        self.assertEqual(waits, [0, 0.011])
        self.assertEqual(times, [21])
        self.assertEqual(r.session("P0001", rows, 20, 1, 2)["serial_after_end"], 1)
        self.assertEqual(r.session("P0001", rows, 20, 0, 2)["serial_available"], 0)
        with self.assertRaises(ValueError):
            r.session("P0001", rows[::-1], 20, 1, 1)

    def test_parser_and_integrity(self):
        header = b"\x02\x01\x01\x05\x06secret"
        block = bytes([1, 6, 6, 9, 2, 0, 5, 1, 8, 15, 1, 15])
        data = (b"PDSR\x00\x01"+struct.pack(">H", len(header))+header
                +struct.pack(">II", len(block), zlib.crc32(block))+block)
        self.assertEqual(r.controller(data), ([r.Event(10, 1, 1, 5, 1, 7)], 16, 1))
        self.assertEqual(r.controller(data+b"xx", partial=True)[2], 0)
        with self.assertRaises(ValueError):
            r.controller(data[:-1]+b"x")

    def test_roundtrip_and_corrupt_index(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp)/"input.xz"
            out = Path(tmp)/"data"
            with lzma.open(path, "wb") as f:
                f.write(b"M,P0001,Controller,0,0,0,0\nV,100,1,1,20,1,45\nE,150\n")
            r.extract(SimpleNamespace(events=path, extra=None, november=None, out=out))
            self.assertEqual(list(r.recordings(out))[0][1], [r.Event(100, 1, 1, 20, 1, 45)])
            index = out/"index.csv"
            index.write_text(index.read_text().replace("P0001,1,", "P0001,2,"))
            with self.assertRaises(ValueError):
                list(r.recordings(out))


if __name__ == "__main__":
    unittest.main()
