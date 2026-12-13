"""Offline tests for the Azure catalog. No raw corpus or network needed."""
from contextlib import redirect_stdout
import csv
from dataclasses import replace
import gzip
import hashlib
import io
import json
from pathlib import Path
import runpy
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch
from zipfile import ZipFile



m = SimpleNamespace(**runpy.run_path(str(Path(__file__).with_name("mmsys_catalog.py"))))


def fixture(i=0, rate=100_000, n=700):
    return dict(archive="emulated_dataset_chunk_0.zip", member=f"{i:05d}.json",
                sha256=f"{i:064x}", true_capacity=[rate] * n, true_loss_rate=[0] * n)


def load_csv(path):
    with path.open(encoding="utf8", newline="") as f:
        return list(csv.DictReader(f))


class CatalogTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)

    def test_trim_paired_tail_while_preserving_zero_and_grid(self):
        doc = fixture()
        doc["true_capacity"][:2] = [99999.99, 0.9999999999999999e5]
        doc["true_loss_rate"][:3] = [100, 0.25, 0.35]
        for name in ("true_capacity", "true_loss_rate"):
            doc[name] += [None] * 50
        c = m.analyze("00000", doc)
        self.assertEqual((c.valid, c.total, c.outage_steps), (700, 750, 1))
        self.assertEqual(c.excerpt.tolist(), [[0, 100000, 1000], [1, 100000, 2],
                                              [2, 100000, 4], [3, 100000, 0]])
        self.assertEqual((c.kind, c.focus, c.start, c.band), ("outage", "loss", 0, "100-250k"))

    def test_bad_samples_never_become_unlimited_capacity_or_shift_time(self):
        for key, i, x in [("true_loss_rate", 0, None), ("true_capacity", -1, None),
                          ("true_capacity", 5, None), ("true_loss_rate", -1, None),
                          ("true_capacity", 0, 0), ("true_loss_rate", 1, -1),
                          ("true_loss_rate", 1, 100.1), ("true_capacity", 1, True),
                          ("true_loss_rate", 0, "1"), ("true_capacity", 5, float("inf")),
                          ("true_loss_rate", 2, float("nan"))]:
            doc = fixture()
            doc[key][i] = x
            with self.subTest(key=key, i=i, x=x), self.assertRaises(ValueError):
                m.series(doc)
        for doc in (fixture(n=666), dict(fixture(), true_capacity=[123])):
            with self.assertRaises(ValueError):
                m.series(doc)
        doc = fixture()
        doc["true_capacity"][55] = doc["true_loss_rate"][55] = None
        with self.assertRaises(ValueError):
            m.series(doc)

    def test_changes_at_event_edges_and_rate_bands(self):
        for k, factor, label in [(200, 10, "drop10"), (40, 4, "drop4"),
                                 (160, 2, "drop2"), (940, 1.5, "drift")]:
            doc = fixture(n=1000)
            doc["true_capacity"][:k] = [100_000 * factor] * k
            c = m.analyze("00000", doc)
            self.assertEqual((c.at, c.drop, c.kind), (k, factor, label))
            self.assertEqual(c.excerpt[-1].tolist(), [k - c.start, 100000, 0])
            self.assertEqual(c.start, min(333, max(0, k - 100)))
            doc["true_capacity"].reverse()
            r = m.analyze("00000", doc)
            self.assertEqual((r.rise, r.kind, r.focus), (factor, label.replace("drop", "rise"), "rise"))
        self.assertEqual(m.band(99999), "lt100k")
        self.assertEqual(m.band(8_000_000), "8m+")

    def test_loss_buckets_are_percentages(self):
        doc = fixture()
        doc["true_loss_rate"][333] = 20
        c = m.analyze("00000", doc)
        self.assertEqual((c.kind, c.peak, c.at), ("intermittent-lt1", 200, 333))
        for pct, bucket in [(1, "lt5"), (5, "lt10"), (10, "lt20"), (20, "20plus")]:
            doc["true_loss_rate"] = [pct] * 700
            self.assertEqual(m.analyze("00000", doc).kind, "persistent-" + bucket)
        doc["true_capacity"][0] *= 2
        with self.assertRaises(ValueError):
            m.analyze("00000", doc)

    def test_duplicate_tails_and_clipped_windows_stay_together(self):
        a = m.analyze("00000", fixture())
        b = m.analyze("00001", fixture(1, n=750))
        self.assertEqual(a.shape, b.shape)
        c = replace(a, call_id="00002", shape="b" * 64)
        d = m.analyze("00003", fixture(3, rate=250000))
        e = replace(d, call_id="00004", shape=c.shape)
        f = replace(m.analyze("00005", fixture(5, rate=260000)), shape="0" * 64)
        g = replace(m.analyze("00006", fixture(6, rate=270000)), shape="1".zfill(64))
        calls = [a, b, c, d, e, f, g]
        m.partition(calls, {d.shape})
        self.assertEqual([x.split for x in calls], ["legacy"] * 5 + ["holdout", "dev"])
        self.assertEqual(m.select(calls, "dev", "00006"), [g])
        for ids in ("00005", "00006,00006", "00000", "00007"):
            with self.assertRaises(ValueError):
                m.select(calls, "dev", ids)

    def test_legacy_grid_and_digests(self):
        calls = []
        for i in range(24):
            c = m.analyze(f"{i:05d}", fixture(i, rate=1000 + i))
            calls.append(c)
            p = self.root / f"ms-{c.call_id}.csv"
            p.write_text(f"# header\n0,{1000 + i},0\n")
        self.assertEqual(len(m.legacy_shapes(calls, self.root)), 24)
        for text in ("1,1023,0", "0,1023,1"):
            p.write_text(text)
            with self.assertRaises(ValueError):
                m.legacy_shapes(calls, self.root)
        p.unlink()
        with self.assertRaises(ValueError):
            m.legacy_shapes(calls, self.root)

    def test_audited_source_and_metadata(self):
        path = self.root / "part.zip"
        doc = fixture()
        def pack(record):
            with ZipFile(path, "w") as z:
                z.writestr("NOTICE.txt", "test")
                z.writestr("chunk_0/0000000.json", json.dumps(record))
        pack(doc)
        with self.assertRaises(ValueError):
            m.load(path)
        c = m.analyze("00000", doc)
        expected = hashlib.sha256(f"{c.sha} {c.shape} 700 700\n".encode()).hexdigest()
        with patch.dict(m.load.__globals__, CALLS=1, CORPUS=expected):
            self.assertEqual(m.load(path)[0].shape, c.shape)
            for key, bad in (("sha256", "."), ("member", "11111.json"),
                             ("archive", "other.zip"), ("true_capacity", [1] * 700)):
                pack(dict(doc, **{key: bad}))
                with self.assertRaises(ValueError):
                    m.load(path)

    def test_cli_output_time_origin_and_no_overwrite(self):
        doc = fixture(n=1500)
        doc["true_capacity"][800:] = [40000] * 700
        c = replace(m.analyze("00000", doc), shape="1".zfill(64))
        out = self.root / "out"
        index = self.root / "all.csv"
        args = ["catalog", "any.zip", "--out", str(out), "--index", str(index)]
        with patch.dict(m.main.__globals__, load=lambda _: [c], legacy_shapes=lambda *_: set()), \
                patch("sys.argv", args), redirect_stdout(io.StringIO()):
            m.main()
            with self.assertRaises(FileExistsError):
                m.main()
        self.assertEqual(load_csv(index)[0]["schedule_sha256"], c.shape)
        self.assertEqual(load_csv(out / "cases.csv")[0]["start_step"], "700")
        self.assertEqual([r["at_ms"] for r in load_csv(out / "links.csv")], ["0", "6000"])

    def test_only_dev_windows_are_packaged_and_identical_to_plain_csv(self):
        base = m.analyze("00000", fixture())
        dev = [replace(base, split="dev"), replace(base, call_id="00003", split="dev")]
        excluded = [replace(base, call_id="00001", split="legacy"),
                    replace(base, call_id="00002", split="holdout")]
        m.write(self.root / "plain", dev)
        for out in ("one", "two"):
            m.write_dev(self.root / out, dev + excluded)
        for name in ("cases.csv", "links.csv"):
            packed = (self.root / "one" / (name + ".gz")).read_bytes()
            self.assertEqual(gzip.decompress(packed), (self.root / "plain" / name).read_bytes())
            self.assertEqual(packed, (self.root / "two" / (name + ".gz")).read_bytes())
        with self.assertRaises(FileExistsError):
            m.write_dev(self.root / "one", dev)

    def test_committed_windows_are_unique_sorted_and_replayable(self):
        root = m.TRACES / "mmsys24"
        cases = load_csv(root / "cases.csv")
        self.assertEqual(len(cases), 75)
        self.assertEqual({c["split"] for c in cases}, {"dev"})
        self.assertEqual(len({c["band"] for c in cases}), 9)
        self.assertEqual(len({c["kind"] for c in cases}), 18)
        links = {c["case"]: [] for c in cases}
        for r in load_csv(root / "links.csv"):
            links[r["case"]].append(tuple(int(r[k]) for k in ("at_ms", "rate_bps", "loss_permille")))
        self.assertEqual(len({tuple(rows) for rows in links.values()}), len(cases))
        for c in cases:
            rows = links[c["case"]]
            self.assertEqual(rows[0][0], 0)
            self.assertEqual(len(c["source_sha256"]), 64)
            self.assertEqual(c["case"], "ms24-" + c["call_id"])
            event = int(c["event_step"]) - int(c["start_step"])
            self.assertTrue(0 <= event < int(c["steps"]))
            for i, (at, rate, loss) in enumerate(rows):
                self.assertTrue(0 <= at < m.STEPS * 60 and at % 60 == 0)
                self.assertTrue(rate > 0 and 0 <= loss <= 1000)
                if i:
                    self.assertLess(rows[i-1][0], at)
                    self.assertNotEqual(rows[i-1][1:], (rate, loss))
        self.assertEqual(links["ms24-02523"][1][0], 300)
        self.assertEqual(links["ms24-02523"][0][2], 1000)


if __name__ == "__main__":
    unittest.main()
