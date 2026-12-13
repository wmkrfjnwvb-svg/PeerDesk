"""H.264 高刷准入与离线刷新相位的反例。"""
import io
from pathlib import Path
import runpy
import unittest

API = runpy.run_path(str(Path(__file__).with_name("motion_admission.py")))
SLOT = dict(at_us="25", source_changed="true", pending_change="true", encoder_request="false",
            loss_notice="false", view_change="false", restore_native="false", decision="key_pending",
            encoding="false", due="true", pacer_busy="true", key_pending="true", recent_bytes="51",
            rate_window_bytes="50", frame_floor_bytes="30", queued_bytes="20")


class Admission(unittest.TestCase):
    def test_same_transport_conditions_can_lose_to_encoding_and_cadence(self):
        for gate, busy, due in [("encoding", "true", "true"), ("cadence", "false", "false"),
                                ("key_pending", "false", "true")]:
            row = dict(SLOT, decision=gate, encoding=busy, due=due)
            self.assertEqual(API["read_slot"](row, 25, gate, False),
                             (due, "key+window+pacer", "rate"))

    def test_floor_equality_allows_start_even_above_rate_window(self):
        row = dict(SLOT, decision="start", key_pending="false", pacer_busy="false",
                   frame_floor_bytes="51")
        self.assertEqual(API["read_slot"](row, 25, "start", True), ("true", "open", "floor"))
        row.update(decision="in_flight", recent_bytes="52")
        self.assertEqual(API["read_slot"](row, 25, "in_flight", False),
                         ("true", "window", "floor"))

    def test_rejects_wrong_order_missing_observation_and_different_capture(self):
        for change in [dict(at_us="24"), dict(decision="pacer"), dict(pacer_busy="NA"),
                       dict(encoding="true"), dict(queued_bytes="0")]:
            with self.subTest(change=change), self.assertRaises(ValueError):
                API["read_slot"](dict(SLOT, **change), 25, "key_pending", False)
        with self.assertRaises(ValueError):
            API["read_slot"](SLOT, 25, "key_pending", True)

    def test_probe_with_media_in_same_batch_does_not_count_as_held(self):
        raw = """at_us,batch,seq,kind,group,frame,fragment,wire_bytes,rate_bps,queued_packets,tokens_before,tokens_ready,tokens_after
0,1,0,probe,1,NA,NA,1200,10000,1,-1,-1,-1
10,2,1,probe,1,NA,NA,1200,10000,1,-1,1,1
10,2,2,probe,1,NA,NA,1200,10000,1,-1,1,1
20,3,3,probe,1,NA,NA,1200,10000,1,1,2,-78
20,3,4,original,NA,1,0,100,10000,1,1,2,-78
"""
        report = API["wire"](io.StringIO(raw), 4900)
        self.assertEqual((report["probe_bytes"], report["held_batches"]), (4800, 1))
        with self.assertRaises(ValueError):
            API["wire"](io.StringIO(raw), 4800)


class Refresh(unittest.TestCase):
    def test_all_offsets_match_direct_sampling_at_boundaries(self):
        # 按相位直接重放，覆盖同刻替代、跨周期、窗口末拍以及零交付。
        for shown in ([], [0, 0, 2777, 2778, 9000, 9999, 10000], [1, 2, 2779, 5555, 9999]):
            for hz in (30, 240, 360):
                def count(phase):
                    selected = set()
                    for i in range(5):
                        at = (i * 1_000_000 + phase) // hz
                        if at < 10_000:
                            selected.add(sum(t <= at for t in shown))
                    return len(selected - {0})

                # 一微秒区间内所有落点相同，核对两端及所有微秒边界。
                offsets = {0, 999999}
                for t in range(10_001):
                    pos = t * hz % 1_000_000
                    offsets.update((pos, (pos - 1) % 1_000_000))
                counts = list(map(count, offsets))
                report = API["phases"](shown, 10_000, hz)
                self.assertEqual((report["zero"], report["minimum"], report["maximum"]),
                                 (count(0), min(counts), max(counts)))

    def test_same_instant_is_overwritten_even_with_ideal_phase(self):
        report = API["phases"]([0, 0, 5000, 5000], 10_000, 360)
        self.assertEqual((report["always"], report["sometimes"], report["never"]), (2, 0, 2))
        self.assertEqual((report["minimum"], report["maximum"]), (2, 2))

    def test_one_shared_phase_cannot_collect_all_short_lived_frames(self):
        report = API["phases"]([0, 2500, 5000, 7500], 10_000, 100)
        self.assertEqual((report["sometimes"], report["maximum"]), (4, 1))


if __name__ == "__main__":
    unittest.main()
