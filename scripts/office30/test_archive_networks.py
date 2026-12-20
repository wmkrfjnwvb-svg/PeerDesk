"""Small offline tests. No Rust compilation or simulations."""
import gzip
from pathlib import Path
import random
import shutil
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
import archive_networks as a  # noqa: E402


def mock_regzip(_, data, key):
    return gzip.compress(data, mtime=0)


class Transform(unittest.TestCase):
    def test_lossless_and_unknown_records(self):
        csv = a.HEADER+b"x,1,11,127,abc\nx,2,23,5,def\n"
        body, clock = a.split(csv)
        self.assertEqual(clock, b"127\n-122\n")
        self.assertEqual(a.combine(body, clock), csv)
        for raw in (b"other\n", a.HEADER, a.HEADER+b"x,2,44,022,a\n"):
            self.assertEqual(a.split(raw), (raw, b""))

    def test_gzip_mismatch(self):
        with self.assertRaisesRegex(ValueError, "byte-for-byte"):
            a.check_gzip(b"bad", dict(world="test", gzip_bytes=3, gzip_sha256=a.digest(b"abc")))


@unittest.skipUnless(shutil.which("zstd"), "zstd CLI required")
class RoundTrip(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.base = Path(tmp.name)
        self.root, self.out = self.base/"source", self.base/"packed"
        for i in range(2):
            d = self.root/f"{i:016x}"
            d.mkdir(parents=True)
            data = a.HEADER+f"{i},1,55,321,phase\n".encode()
            (d/a.LOG).write_bytes(mock_regzip(None, data, None))
        proc = patch.object(a, "regzip", side_effect=mock_regzip)
        proc.start()
        self.addCleanup(proc.stop)

    def test_restore_preserves_peer_files(self):
        info, checksum = a.pack(self.root, self.out, None, 2, 1)
        self.assertEqual(len(info["shards"]), 1)
        a.restore(self.out, None, None, 2, checksum, 1)
        dst = self.base/"restore"
        sibling = dst/("0"*16)/"result.csv"
        sibling.parent.mkdir(parents=True)
        sibling.write_text("untouched")
        a.restore(self.out, dst, None, 2, checksum, 1)
        for f in self.root.glob("*/"+a.LOG):
            self.assertEqual(f.read_bytes(), (dst/f.parent.name/a.LOG).read_bytes())
        self.assertEqual(sibling.read_text(), "untouched")
        with self.assertRaisesRegex(ValueError, "overwrite"):
            a.restore(self.out, dst, None, 2, checksum, 1)

    def test_archive_chain_and_world_count(self):
        info, checksum = a.pack(self.root, self.out, None, 2, 1)
        with self.assertRaisesRegex(ValueError, "worlds"):
            a.inventory(self.out, 3, checksum)
        with self.assertRaisesRegex(ValueError, "SHA256"):
            a.inventory(self.out, 2, "0"*64)
        shard = self.out/info["shards"][0]["name"]
        shard.write_bytes(b"corrupt")
        with self.assertRaisesRegex(ValueError, "bad shard"):
            a.inventory(self.out, 2, checksum)

    def test_no_partial_output_on_failed_regzip(self):
        with patch.object(a, "regzip", return_value=b"wrong"):
            with self.assertRaisesRegex(ValueError, "byte-for-byte"):
                a.pack(self.root, self.out, None, 2, 1)
        self.assertFalse(self.out.exists())

    def test_missing_input_blocked(self):
        with self.assertRaisesRegex(ValueError, "world count"):
            a.pack(self.root, self.out, None, 3, 1)

    def test_preflight_all_worlds_before_unpacking(self):
        _, checksum = a.pack(self.root, self.out, None, 2, 1)
        dest = self.base/"restore"
        dest.mkdir()
        second = dest/f"{1:016x}"
        second.touch()
        with patch.object(a, "unpack") as unpack:
            for name in (second, dest):
                with self.assertRaises(ValueError):
                    a.restore(self.out, name, None, 2, checksum, 1)
            second.unlink()
            second.symlink_to(self.base/"absent")
            with self.assertRaises(ValueError):
                a.restore(self.out, dest, None, 2, checksum, 1)
            second.unlink()
            second.mkdir()
            (second/a.LOG).symlink_to(self.base/"absent")
            with self.assertRaises(ValueError):
                a.restore(self.out, dest, None, 2, checksum, 1)
            unpack.assert_not_called()
            self.assertFalse((dest/f"{0:016x}").exists())

    def test_split_again_when_shard_is_too_large(self):
        rng = random.Random(42)
        for f in sorted(self.root.glob("*/"+a.LOG)):
            f.write_bytes(mock_regzip(None, rng.randbytes(5000), None))
        with patch.object(a, "LIMIT", 7500):
            info, checksum = a.pack(self.root, self.out, None, 2, 1)
            self.assertEqual(len(info["shards"]), 2)
            a.restore(self.out, None, None, 2, checksum, 2)


if __name__ == "__main__":
    unittest.main()
