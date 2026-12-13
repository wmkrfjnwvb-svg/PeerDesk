"""从一帧的双向记录复现旧图已经显示、发送端却判丢的情况。"""
import csv
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest


class FrameDebug(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.put("frames", "frame_id,captured_us,encoded_us,key,budget_bytes,payload_bytes,"
                 "width,height,qp,lost_ids,settled_us,verdict,shown_us,trigger_frame,luma_psnr_db\n"
                 "7,0,2,false,2000,1300,16,16,17,,12,timeout,8,6,41\n"
                 "8,13,15,true,1600,1500,16,16,44,7,NA,NA,NA,NA,NA\n")
        self.put("pacing", "seq,frame,kind,at_us,fragment,wire_bytes,rate_bps\n"
                 "1,7,original,2,0,1100,20000\n2,NA,probe,3,NA,100,20000\n"
                 "3,7,rtx,6,0,1100,20000\n")
        self.put("arrivals", "seq,arrived_us\n1,7\n2,5\n")
        self.put("opportunities", "at_us,decision,pending_change,key_pending,queued_bytes\n"
                 "0,start,true,false,0\n16,reference,true,true,0\n")
        self.put("feedback", "seq,generated_us,processed_us,floor,delivered,progress,nacks,"
                 "scheduled,reason\n0,4,6,6,1,7:1,7:0,7:0,settled\n1,9,NA,7,1,,,,settled\n"
                 "2,14,18,7,1,,,,idle\n3,15,17,7,1,,,,received\n")

    def put(self, table, text):
        (self.root / (table + ".csv")).write_text(text, encoding="utf-8")

    def debug(self, *args, frame=7):
        return subprocess.run([sys.executable, "-I", str(Path(__file__).with_name("h264_debug.py")),
                               str(self.root), "--frame", str(frame), *args],
                              capture_output=True, text=True, check=False)

    def test_distinguishes_receipt_wait_from_pacer_and_initial_slot(self):
        self.put("opportunities", "at_us,decision,pending_change,key_pending,queued_bytes,"
                 "input_slot_busy,awaiting_input_receipt\n"
                 "16,in_flight,true,false,0,false,true\n")
        result = self.debug()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("input_slot_busy=false awaiting_input_receipt=true", result.stdout)

    def test_report_is_visible_to_the_sender_only_when_processed(self):
        result = self.debug()
        self.assertEqual(result.returncode, 0, result.stderr)
        events = list(csv.DictReader(result.stdout.splitlines()))
        times = [int(e["at_us"]) for e in events]
        self.assertEqual(times, sorted(times))
        self.assertEqual([e["seq"] for e in events if e["event"] == "arrive"], ["1"])
        self.assertEqual([e["at_us"] for e in events if e["event"] == "confirmed"], ["17"])
        self.assertEqual([e["at_us"] for e in events if e["event"] == "timeout"], ["12"])
        self.assertEqual([e["at_us"] for e in events if e["event"] == "repair"], ["13"])
        self.assertIn("trigger_frame=6", next(e["detail"] for e in events if e["event"] == "shown"))
        self.assertTrue(any("scheduled=0" in e["detail"] for e in events))
        self.assertFalse(any("probe" in e["detail"] for e in events))

    def test_mermaid_preserves_reordered_feedback_and_unknowns(self):
        diagram = self.debug("--mermaid")
        self.assertEqual(diagram.returncode, 0, diagram.stderr)
        self.assertTrue(diagram.stdout.startswith("sequenceDiagram\n"))
        self.assertIn("8 us shown", diagram.stdout)
        self.assertIn("9 us report seq=1 reason=settled bit=1", diagram.stdout)
        self.assertIn("12 us timeout", diagram.stdout)
        self.assertIn("RX-->>TX: F7 17 us confirmed", diagram.stdout)
        self.assertIn("17 us confirmed", diagram.stdout)
        self.assertNotIn("18 us confirmed", diagram.stdout)
        other = self.debug("--mermaid", frame=8)
        self.assertEqual(other.returncode, 0, other.stderr)
        self.assertNotIn(" us shown", other.stdout)
        self.assertNotIn(" us confirmed", other.stdout)

    def test_enrich_only_matching_directions_and_frames(self):
        self.put("debug", "at_us,event,seq,frame_id,detail\n"
                 "2,publish,NA,7,original=1 parity=0 loss_permille=200\n"
                 "5,receive,2,NA,held=1\n"
                 "6,retry,0,7,fragment=0 reason=schedule\n"
                 "6,retry,0,8,fragment=5 reason=too_early\n"
                 "6,feedback,0,NA,early=1 capped=0\n"
                 "7,receive,1,NA,recovered=1\n"
                 "8,display,NA,7,trigger_frame=6\n"
                 "15,publish,NA,8,original=15 parity=7\n"
                 "18,feedback,2,NA,unsent=1\n")
        result = self.debug()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("parity=0 loss_permille=200", result.stdout)
        same_time = [r["event"] for r in csv.DictReader(result.stdout.splitlines())
                     if r["at_us"] == "2"]
        self.assertEqual(same_time, ["encode", "publish", "send"])
        self.assertIn("early=1 capped=0", result.stdout)
        self.assertIn("fragment=0 reason=schedule", result.stdout)
        self.assertNotIn("fragment=5", result.stdout)
        self.assertIn("recovered=1", result.stdout)
        self.assertNotIn("parity=7", result.stdout)
        self.assertNotIn("held=1", result.stdout)
        self.assertNotIn("unsent=1", result.stdout)

    def test_rejects_inconsistent_traces(self):
        self.assertNotEqual(self.debug(frame=999).returncode, 0)
        self.put("arrivals", "seq,arrived_us\n1,1\n")
        self.assertNotEqual(self.debug().returncode, 0)
        self.put("arrivals", "seq,arrived_us\n1,7\n1,8\n")
        self.assertNotEqual(self.debug().returncode, 0)
