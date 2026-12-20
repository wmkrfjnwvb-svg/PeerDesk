"""Synthetic input only. No archive required."""
import csv
import io
import unittest

import text


def stat(second, body):
    return f"2000-01-01 01:02:{second:02}.000Z INFO stats: {body}\n"


TX = "发送 帧 0 关键帧 0 画面 0 kbps 线上 1 kbps 目标 700 kbps 编码 60 ms RTT 81 ms"
RX = "接收 帧 1 画面 32 kbps 最长间隔 500 ms RTT 20 ms"
DECODE = "接收端 收齐 1 帧，收齐用时 平均 90.5 ms、最长 104.3 ms；解码 28.3/32.5 ms（1 次）"


def timeline(data):
    return [text.normalized(r) for r in text.parse(data, "N001")]


def issues(rows):
    f = io.StringIO()
    text.replay(rows, f)
    return list(csv.DictReader(io.StringIO(f.getvalue())))


class TextTest(unittest.TestCase):
    def test_preserve_offsets_and_split_direction_and_holes(self):
        rows = timeline(stat(0, TX) + stat(1, TX) + stat(7, TX) + stat(8, RX))
        self.assertEqual([r["elapsed_ms"] for r in rows], [0, 1000, 0, 0])
        self.assertEqual([r["series"] for r in rows], [1, 1, 2, 3])
        self.assertEqual([i["samples"] for i in issues(rows)], ["2", "1", "1"])

    def test_sender_detail_is_not_a_decision_or_a_cached_encoding_alarm(self):
        row, = timeline(stat(0, TX) + stat(0, "决定 降码率 排队 90 ms")
                        + stat(0, "码率估计 最近反馈：排队 43 ms")
                        + stat(0, "采集 新画面 0 帧，读取 29 次；出错重开 0 次"))
        self.assertEqual(row["activity"], 1)
        self.assertEqual(list(text.flags(row)), [1, 4])

    def test_receiver_mean_max_and_missing_values_are_distinct(self):
        a, b = timeline(stat(0, RX) + stat(0, DECODE) + stat(1, RX) + stat(2, DECODE))
        self.assertEqual((a["decode_mean_ms"], a["decode_max_ms"]), (28.3, 32.5))
        self.assertEqual(list(text.flags(a)), [3, 5, 7])
        self.assertNotIn("decode_mean_ms", b)
        self.assertNotIn("queue_ms", b)
        self.assertEqual(list(text.flags(b)), [3])

    def test_motion_requires_independent_label(self):
        row, = timeline(stat(0, RX))
        for activity in (0, 1):
            self.assertNotIn(8, text.flags(dict(row, activity=activity)))
        self.assertIn(8, text.flags(dict(row, activity=2)))
        self.assertNotIn(8, text.flags(dict(row, activity=2, isolated=1)))
        self.assertNotIn(8, text.flags(dict(row, activity=2, frames=25)))

    def test_no_private_columns_or_non_numeric_data(self):
        row, = timeline(stat(0, TX + " 备注 EXAMPLE_PRIVATE_FIELD"))
        self.assertNotIn("PRIVATE", str(row))
        for changed in ({"source": "not-an-id"}, {"memo": "anything"}, {"frames": "=1"}):
            with self.assertRaises(ValueError):
                issues([dict(row, **changed)])

    def test_isolates_never_form_a_run(self):
        row, = timeline(stat(0, RX))
        samples = [dict(row, isolated=1, elapsed_ms=t) for t in (0, 1000)]
        self.assertEqual([i["samples"] for i in issues(samples)], ["1", "1"])


if __name__ == "__main__":
    unittest.main()
