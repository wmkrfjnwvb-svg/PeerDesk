"""Generated evidence only. No native engine or network is used."""
import csv
from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import text_evidence as evidence


def write(path, header, rows):
    with path.open("w", newline="", encoding="utf-8") as fp:
        writer = csv.writer(fp)
        writer.writerow(header.split(","))
        writer.writerows(rows)


def amend(path, transform):
    with path.open(encoding="utf-8", newline="") as fp:
        header, *rows = csv.reader(fp)
    transform(rows)
    write(path, ",".join(header), rows)


class TextEvidence(unittest.TestCase):
    seed = 31
    end = 2_033_333
    phases = [f"phase-{n:02}" for n in range(16)]

    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        (self.root / "input.world").write_text(
            "world 1\nseed 31\nfps 30\nphases 1\nphase.0 action=typing frames=1\n", encoding="utf-8")
        (self.root / "run.txt").write_text("mode=Text fps=30 seed=31\n", encoding="utf-8")
        write(self.root / "sources.csv", evidence.SOURCES, [
            [1, 1, 0, 1, 0, 0, "", "", "", "", "", 0, 0],
            [1, 2, 20_000, 2, 1, 2, 1, 0, 0, 20_000, "typing", 1, 0],
        ])
        refs = []
        for source, t in [(1, 0), (2, 20_000)]:
            for row in self.specimens(source):
                refs.append([source, t, source - 1, 0] + row)
        write(self.root / "text-reference.csv", evidence.REFERENCE, refs)
        for index, phase in enumerate(self.phases):
            self.make_phase(index, self.root / phase)

    def specimens(self, scene, missing=False, errors=0, wrong_digit=False):
        for i, row in enumerate(evidence._layout(self.seed, scene - 1, 0)):
            label = row[-1]
            if missing:
                yield list(row) + ["", 19, 19, 19, 8, 8, "NA", "NA", "NA"]
            else:
                if i == 0 and wrong_digit:
                    yield list(row) + [label[:-1] + "?", 19, 1, 1, 8, 1, 99, 1, 0]
                elif i == 0 and errors:
                    yield list(row) + ["?" * errors + label[errors:], 19, errors, errors,
                                       8, 0, 99, 1, 0]
                else:
                    yield list(row) + [label, 19, 0, 0, 8, 0, 99, 1, 0]

    def make_phase(self, index, folder, errors=0, wrong_digit=False):
        folder.mkdir(exist_ok=True)
        slots, readings, ocr = [], [], []
        phase_us = (index * 1_000_000 + 959) // 960
        shown_at = None
        for slot in range(124):
            t = ((slot * 16 + index) * 1_000_000 + 959) // 960
            if t > self.end:
                break
            if t < 40_000:
                slots.append([phase_us, slot, t, "", "", "", "", "", 0, 0, "", 0, 0])
            else:
                fresh = int(shown_at is None)
                if fresh:
                    shown_at = t
                slots.append([phase_us, slot, t, 40_000, 9, 2, 2, 20_000, fresh,
                              fresh, 1 if fresh else "", 0, 0])
        times = [0, 20_000, shown_at, 120_000, 270_000, 520_000, 1_020_000]
        for t, stop in zip(times, times[1:] + [self.end]):
            expected = 1 if t == 0 else 2
            elapsed = t if t == 0 else t - 20_000
            missing = t < shown_at
            actual = "" if missing else 2
            prefix = [phase_us, t, stop - t, elapsed, int(t >= 120_000), expected, actual]
            if missing:
                readings.append(prefix + ["", "missing", 114, 114, 114, 48, 48] + ["NA"] * 5)
            else:
                wrong = int(wrong_digit)
                readings.append(prefix + [9, "current", 114, errors + wrong, errors + wrong,
                                          48, wrong, 99, 1, 0, 99, 1])
            for basis in (("target",) if missing else ("target", "same")):
                for row in self.specimens(expected, missing, errors, wrong_digit):
                    ocr.append([phase_us, t, expected, actual, basis] + row)
        write(folder / "slots.csv", evidence.SLOTS, slots)
        write(folder / "display.csv", evidence.DISPLAY, readings)
        write(folder / "text.csv", evidence.TEXT, ocr)

    def rejected(self):
        with self.assertRaises(ValueError):
            evidence.validate_text(self.root, self.phases)

    def test_complete_and_below_one_percent(self):
        evidence.validate_text(self.root, self.phases)
        self.make_phase(0, self.root / self.phases[0], errors=1)
        evidence.validate_text(self.root, self.phases)

    def test_above_one_percent_and_single_wrong_critical_digit(self):
        self.make_phase(0, self.root / self.phases[0], errors=2)
        self.rejected()
        self.make_phase(0, self.root / self.phases[0], wrong_digit=True)
        self.rejected()

    def test_missing_reference_and_duplicate_ocr(self):
        path = self.root / "text-reference.csv"
        original = path.read_bytes()
        amend(path, lambda rows: rows.pop())
        self.rejected()
        path.write_bytes(original)
        amend(self.root / self.phases[0] / "text.csv", lambda rows: rows.append(rows[-1]))
        self.rejected()

    def test_false_reference_characters_and_ocr_counts(self):
        path = self.root / "text-reference.csv"
        original = path.read_bytes()
        amend(path, lambda rows: rows[0].__setitem__(7, "伪造"))
        self.rejected()
        path.write_bytes(original)
        amend(self.root / self.phases[0] / "text.csv", lambda rows: rows[-1].__setitem__(11, "7"))
        self.rejected()

    def test_shortened_observation_and_omitted_window(self):
        path = self.root / self.phases[0] / "display.csv"
        original = path.read_bytes()
        amend(path, lambda rows: rows[-1].__setitem__(2, "0"))
        self.rejected()
        path.write_bytes(original)
        amend(path, lambda rows: rows.pop(-2))
        self.rejected()

    def test_missing_last_slot_and_wrong_phase(self):
        path = self.root / self.phases[0] / "slots.csv"
        original = path.read_bytes()
        amend(path, lambda rows: rows.pop())
        self.rejected()
        path.write_bytes(original)
        amend(path, lambda rows: rows[1].__setitem__(0, "1"))
        self.rejected()

    def test_input_must_be_visible_exactly_once(self):
        path = self.root / self.phases[0] / "slots.csv"
        original = path.read_bytes()
        amend(path, lambda rows: rows[3].__setitem__(10, ""))
        self.rejected()
        path.write_bytes(original)
        amend(path, lambda rows: rows[4].__setitem__(10, "1"))
        self.rejected()

    def test_reference_layout_and_rollover(self):
        first = next(evidence._layout(31, 0, 0))
        self.assertEqual(first, ("12", "light", "71", "订单金额未末Order00000031"))
        shifted = next(evidence._layout(31, 0, 28))
        self.assertEqual(shifted, ("12", "dark", "67", "安全口令日目Il1O001000034"))
        self.assertTrue(next(evidence._layout((1 << 64) - 1, 1, 0))[3].endswith("00104728"))


if __name__ == "__main__":
    unittest.main()
