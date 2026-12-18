"""离线复核配对判分、逐帧原片长度、亮度和显示时刻。"""
from collections import defaultdict
import csv
import gzip
from pathlib import Path
import subprocess
import sys
import tempfile

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[4]
EQUAL = ("frame_id", "captured_us", "encoded_us", "key", "width", "height", "qp",
         "payload_bytes", "verdict", "luma_psnr_db")


def rows(path):
    with gzip.open(path, "rt") as f:
        return list(csv.DictReader(f))


def load(tag):
    result = rows(HERE / (tag + ".csv.gz"))
    index = {r["world_hash"]: r for r in result}
    assert len(index) == len(result) and not any(r["error"] for r in result)
    frames = defaultdict(list)
    for r in rows(HERE / (tag + "-frames.csv.gz")):
        frames[r["world_hash"]].append(r)
    assert frames.keys() == index.keys()
    for key in frames:
        assert len(frames[key]) == int(index[key]["frames"])
    return index, frames


def compare():
    a, before = load("base")
    b, after = load("trial")
    assert a.keys() == b.keys() == {f.stem for f in (HERE / "worlds").glob("*.world")}
    with tempfile.TemporaryDirectory() as tmp:
        base, trial = [Path(tmp) / x for x in ("base", "trial")]
        for target in (base, trial):
            target.write_bytes(gzip.decompress((HERE / (target.name + ".csv.gz")).read_bytes()))
        subprocess.run([sys.executable, "-I", ROOT / "scripts" / "paired-compare.py",
                        base, trial, "--strict"], check=True)
    print("场景 张数 重传前 重传后 发送节省B 提前显示张数 最大提前量µs")
    for k, row in a.items():
        speed = []
        for x, y in zip(before[k], after[k], strict=True):
            for field in EQUAL:
                assert x[field] == y[field], (k, field, x["frame_id"])
            if x["shown_us"] != y["shown_us"]:
                assert int(x["shown_us"]) > int(y["shown_us"])
                speed.append(int(x["shown_us"]) - int(y["shown_us"]))
        saved = int(row["sent_bytes"]) - int(b[k]["sent_bytes"])
        assert saved >= 0 and int(row["retransmitted"]) >= int(b[k]["retransmitted"])
        print(row["name"], row["frames"], row["retransmitted"], b[k]["retransmitted"],
              saved, len(speed), max(speed, default=0))


if __name__ == "__main__":
    compare()
