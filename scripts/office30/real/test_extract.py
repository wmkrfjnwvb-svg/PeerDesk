import lzma
import tempfile
import unittest
from pathlib import Path

import extract


class ExtractTest(unittest.TestCase):
    def test_feedback_has_no_lookahead(self):
        s = extract.Session("P0001", 0, 60)
        s.frames = [(10, 1, 1, 400, 7, 8, 100, 35, 0), (20, 2, 2, 90, None, None, 20, None, 0)]
        s.feedback = [(10, 50, 30, 10, 500, 800000, 0), (21, 40, 20, 1, 0, 700000, 2)]
        one, two = list(extract.timeline(s))
        self.assertEqual(one, ("P0001", 1, 10, 2, 7, 400, 1, None, None, None, 21,
                               None, None, None, 60, 100, 35, 0))
        self.assertEqual(two[3:11], (None, None, 90, 2, 800000, 50, 10, 21))
        s.feedback.pop()
        self.assertIsNone(next(extract.timeline(s))[10])

    def test_metadata_filter_and_missing(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "events.csv.xz"
            def write(source):
                with lzma.open(path, "wt") as dst:
                    dst.write(f"M,{source},Host,60,0,0,0\nN,1,1\nF,9,1,0,10,0,255,0,0,0,20,20\nE,10\n")
            write("P0002")
            s, = extract.archived(path)
            self.assertEqual(s.no_output, 1)
            row, = extract.timeline(s)
            self.assertEqual(len(row), len(extract.HEADERS["frames"].split(",")))
            self.assertEqual(row[3:5], (None, None))
            self.assertEqual(row[-3:], (None, None, 0))
            write("private-path")
            with self.assertRaises(ValueError):
                list(extract.archived(path))

    def test_public_legacy(self):
        sessions = list(extract.legacy())
        self.assertEqual(len(sessions), 36)
        self.assertEqual(sum(len(s.frames) for s in sessions), 20714)
        self.assertEqual(len({s.signature() for s in sessions}), 36)
        self.assertTrue(all(s.ends == 1 and not s.gaps for s in sessions))
        first, second = extract.legacy(partial=True)
        self.assertEqual((len(first.frames), len(second.views), first.ends, second.ends), (420, 719, 0, 0))

    def test_invalid_block_and_frame_order(self):
        with self.assertRaises(ValueError):
            extract.parse(b"PDSR\x00\x01\x00\x03\x02\x01\x00" + b"\x00"*7 + b"\x01", "X01")
        s = extract.Session("X01", 0, 60, frames=[(10, 2, 0, 7, None, 0, None, None, 0)])
        with self.assertRaises(ValueError):
            list(extract.timeline(s))


if __name__ == "__main__":
    unittest.main()
