"""同一批真实变化须按源版本逐一配对，禁止通过调整比较分母改善尾延迟。"""
import csv
import gzip
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

HEADER = ("world_hash,seed,session,screen,source,event,at_us,frame_id,"
          "captured_source,captured_us,luma_psnr_db\n")


def timeline(first, second=None):
    events = ["1,source,0,NA,NA,NA,NA", "1,shown,1,1,1,0,40",
              "2,source,10,NA,NA,NA,NA", "3,source,20,NA,NA,NA,NA",
              f"3,shown,{first},2,3,20,30", "4,source,40,NA,NA,NA,NA"]
    if second:
        events.append(f"4,shown,{second},3,4,40,29")
    events += ["5,source,80,NA,NA,NA,NA", "5,end,100,NA,NA,NA,NA"]
    return "".join("world,1,session,screen," + e + "\n" for e in events)


class PairedInput(unittest.TestCase):
    def compare(self, old, new, *flags):
        with tempfile.TemporaryDirectory() as d:
            before = Path(d) / "a.csv"
            before.write_text(HEADER + old, encoding="utf-8")
            after = Path(d) / "b.csv.gz"
            with gzip.open(after, "wt", encoding="utf-8") as stream:
                stream.write(HEADER + new)
            return subprocess.run([sys.executable, "-I", str(Path(__file__).with_name("paired_input.py")),
                                   str(before), str(after), *flags], text=True, capture_output=True, check=False)

    def test_newly_covered_change_is_separate_from_two_both_versions_covered(self):
        result = self.compare(timeline(30), timeline(27, 79))
        self.assertEqual(result.returncode, 0, result.stderr)
        row, = csv.DictReader(result.stdout.splitlines())
        self.assertEqual([row[k] for k in ("changes", "common", "gained", "lost", "pending_both")],
                         ["4", "2", "1", "0", "1"])
        self.assertEqual((row["faster"], row["slower"]), ("2", "0"))
        self.assertEqual((row["old_p95_us"], row["new_p95_us"]), ("20", "17"))
        self.assertEqual((row["new_p99_us"], row["new_max_us"]), ("17", "17"))

    def test_lost_responses_cannot_be_reported_as_zero_latency(self):
        no_show = "".join(s for s in timeline(35).splitlines(True) if ",shown," not in s)
        result = self.compare(timeline(30), no_show)
        self.assertEqual(result.returncode, 0, result.stderr)
        row, = csv.DictReader(result.stdout.splitlines())
        self.assertEqual((row["lost"], row["old_max_us"], row["new_max_us"]), ("2", "NA", "NA"))

    def test_first_response_and_final_position_can_move_in_opposite_directions(self):
        def finish(first, last):
            return timeline(first).replace(
                "world,1,session,screen,5,end",
                f"world,1,session,screen,5,shown,{last},3,5,80,40\nworld,1,session,screen,5,end")
        result = self.compare(finish(30, 85), finish(24, 99), "--endpoints")
        self.assertEqual(result.returncode, 0, result.stderr)
        row, = csv.DictReader(result.stdout.splitlines())
        self.assertEqual((row["old_first_change_us"], row["new_first_change_us"]), ("20", "14"))
        self.assertEqual((row["old_final_change_us"], row["new_final_change_us"]), ("5", "19"))

    def test_final_position_without_output_is_only_a_lower_bound(self):
        result = self.compare(timeline(30), timeline(26, 75), "--endpoints")
        self.assertEqual(result.returncode, 0, result.stderr)
        row, = csv.DictReader(result.stdout.splitlines())
        for side in ("old", "new"):
            self.assertEqual(row[side + "_final_change_us"], "NA")
            self.assertEqual(row[side + "_final_pending_us"], "20")

    def test_still_screen_has_no_interaction_even_if_a_picture_arrived(self):
        still = ("world,1,session,screen,1,source,0,NA,NA,NA,NA\n"
                 "world,1,session,screen,1,shown,1,1,1,0,40\n"
                 "world,1,session,screen,1,end,20,NA,NA,NA,NA\n")
        result = self.compare(still, still, "--endpoints")
        self.assertEqual(result.returncode, 0, result.stderr)
        row, = csv.DictReader(result.stdout.splitlines())
        self.assertEqual((row["changes"], row["old_first_change_us"], row["new_final_change_us"],
                          row["new_final_pending_us"]), ("0", "NA", "NA", "NA"))

    def test_changed_cadence_end_and_duplicates_are_rejected(self):
        a = timeline(30)
        for bad in (a.replace("source,20,", "source,19,"), a.replace("end,100,", "end,99,"), a+a):
            result = self.compare(a, bad)
            self.assertEqual(result.returncode, 2)
            self.assertIn("invalid evidence", result.stderr)
            self.assertFalse(result.stdout)
