"""Synthetic native logs only. No RTC library or simulator is needed."""

import csv
from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from slots import SLOTS, SOURCES, validate_slots


def write(path, header, rows, delimiter=","):
    with path.open("w", encoding="utf-8", newline="") as f:
        out = csv.writer(f, delimiter=delimiter)
        out.writerow(header.split(","))
        out.writerows(rows)


class SlotEvidence(unittest.TestCase):
    phases = [f"phase-{i:02}" for i in range(16)]
    end = 2_050_000

    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.folder = Path(temp.name)
        self.task = dict(fps=60, source_fps=120, mode="marker")
        # Per-phase ceilings yield 1 + 2 frames, not 2.
        (self.folder / "input.world").write_text(
            "world 1\nrng_layout 1\nfps 120\nphases 2\nphase.0 action=video frames=1\n"
            "phase.1 action=video frames=3\n", encoding="utf-8")
        write(self.folder / "sources.csv", SOURCES, [
            [1, 1, 0, 1, 0, 0] + [""] * 7,
            [1, 2, 12000, "", "", 0] + [""] * 7,
            [1, 3, 16000, 2, 0, 0] + [""] * 7,
        ])
        # Frame 2 never arrives. Frame 1 is superseded, frame 4 changes
        # scene, and the two same-source refinements are not fresh frames.
        self.pictures = [(1000, 1, 1), (1000, 3, 1), (20000, 4, 2), (40000, 0, ""),
                         (55000, 5, 2), (self.end - 1, 6, 2)]
        write(self.folder / "accepted.tsv", "observed_us,source,frame",
              [(0, 1, 1), (0, 1, 2), (0, 1, 3), (17000, 2, 4), (50000, 2, 5),
               (self.end - 1000, 2, 6)], "\t")
        trace = [[90000, "true", "trace_start", "ideal_handshake"]]
        for at, frame, source in self.pictures:
            sei = f"Some({source})" if source else "None"
            trace.append([90000 + at, "false", "decoded",
                          f"frame={frame} source={sei} rtp=1 bytes=1 decode_wall_us=2 backend=cpu"])
        write(self.folder / "rtc.tsv", "world_us,host,event,value", trace, "\t")
        self.scanout()

    def scanout(self, receipt=""):
        for phase, name in enumerate(self.phases):
            directory = self.folder / name
            directory.mkdir(exist_ok=True)
            rows = []
            pending = self.pictures.copy()
            visible = [""] * 5
            latest = skipped = 0
            for step in range(phase, 1969, 16):
                tick = (step * 1_000_000 + 959) // 960
                arrived = []
                while pending and pending[0][0] <= tick:
                    arrived.append(pending.pop(0))
                fresh, action = 0, ""
                if arrived:
                    skipped += len(arrived) - 1
                    at, frame, source = arrived[-1]
                    scene, created = (1, 0) if source == 1 else (3, 16000)
                    if not source and self.task["mode"] == "replay":
                        scene, created = "", ""
                    if scene and scene > latest:
                        fresh, latest = 1, scene
                        if scene == 3:
                            action = receipt
                    visible = [at, frame, source, scene, created]
                rows.append([rows[0][0] if rows else tick, len(rows), tick] + visible
                            + [fresh, int(bool(arrived)), action, 0, skipped])
            write(directory / "slots.csv", SLOTS, rows)

    def validate(self):
        validate_slots(self.folder, self.phases, self.task)

    def corrupt(self, change, phase=0):
        path = self.folder / self.phases[phase] / "slots.csv"
        with path.open(encoding="utf-8", newline="") as f:
            _, *rows = csv.reader(f)
        change(rows)
        write(path, SLOTS, rows)
        with self.assertRaises(ValueError):
            self.validate()

    def test_initial_blank_overwrite_refinement_and_final_tick(self):
        self.validate()

    def test_phase_zero_can_already_have_a_picture(self):
        path = self.folder / "rtc.tsv"
        path.write_text(path.read_text(encoding="utf-8").replace("91000\tfalse", "90000\tfalse", 1),
                        encoding="utf-8")
        self.pictures[0] = (0, 1, 1)
        self.scanout()
        self.validate()

    def test_replay_unstamped_picture_cannot_create_fresh_source(self):
        self.task["mode"] = "replay"
        self.scanout()
        self.validate()
        self.corrupt(lambda rows: rows[3].__setitem__(8, "1"))

    def test_observed_input_can_survive_unsubmitted_scene(self):
        write(self.folder / "sources.csv", SOURCES, [
            [1, 1, 0, 1, 0, 0] + [""] * 7,
            [1, 2, 12000, "", "", 2, 8, 4, 0, 12000, "typing", "", ""],
            [1, 3, 16000, 2, 4, 2] + [""] * 7,
        ])
        self.scanout(receipt="8")
        self.validate()
        self.corrupt(lambda rows: rows[2].__setitem__(10, ""))

    def test_missing_phase_zero_endpoint(self):
        self.corrupt(lambda rows: rows.pop())

    def test_wrong_fractional_tick(self):
        self.corrupt(lambda rows: rows[2].__setitem__(2, str(int(rows[2][2]) + 1)), 7)

    def test_missing_middle_tick(self):
        self.corrupt(lambda rows: rows.pop(12), 15)

    def test_earlier_same_time_callback_cannot_win(self):
        self.corrupt(lambda rows: rows[1].__setitem__(4, "1"))

    def test_cannot_hide_pending_decode_by_holding_previous(self):
        self.corrupt(lambda rows: rows[2].__setitem__(slice(3, 10), rows[1][3:8] + ["0", "0"]))

    def test_false_stamp_on_held_picture(self):
        self.corrupt(lambda rows: rows[6].__setitem__(4, "9"))

    def test_incorrect_overwrite_count(self):
        self.corrupt(lambda rows: rows[1].__setitem__(12, "0"))

    def test_wrong_source_clock(self):
        self.corrupt(lambda rows: rows[2].__setitem__(7, "17000"))

    def test_decode_without_matching_sender(self):
        path = self.folder / "accepted.tsv"
        path.write_text(path.read_text(encoding="utf-8").replace("0\t1\t3\n", ""),
                        encoding="utf-8")
        with self.assertRaises(ValueError):
            self.validate()


if __name__ == "__main__":
    unittest.main()
