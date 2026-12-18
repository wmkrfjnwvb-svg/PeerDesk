"""核对固定原图、固定时点下更细的起步 QP 对全程误差的影响。只调用外部工具。"""
import csv
import gzip
import io
from pathlib import Path
import re
import runpy
import subprocess
import sys

HERE = Path(__file__).resolve().parent
codec = runpy.run_path(str(HERE / "codec.py"))
SSE = codec["SSE"]
CASES = {
    "slow": ("main", []),
    "faster": ("main", ["--subme", "8", "--trellis", "2"]),
    "fast": ("high", ["--trellis", "2"]),
    "veryfast": ("high", ["--subme", "6", "--trellis", "1"]),
}


def planned(qp):
    return qp - min(4, max(qp - 30, 0))


def regenerate(folder):
    """复用 codec.py 的合成器和独立像素计分。使用空的实验目录。"""
    with (folder / "input.yuv").open("xb") as f:
        subprocess.run([folder / "source", folder / "original.264"],
                       input=gzip.decompress(codec["PAIRS"].read_bytes()), stdout=f, check=True)
    codec["measure"](folder, "original")
    with gzip.open(HERE / "codec.csv.gz", "rt") as f:
        archived = [r for r in csv.DictReader(f) if r["case"] == "original"]
    lengths = (folder / "original.length").read_text().splitlines()
    with (folder / "original.csv").open() as f:
        for a, b, size in zip(archived, csv.DictReader(f), lengths, strict=True):
            assert all(a[k] == b[k] for k in ("frame_id", *SSE, "change_n"))
            assert int(a["bytes"]) == int(size) + 6
    qs = [planned(int(x["qp"])) for x in codec["pairs"]()]
    qfile = folder / "early.qp"
    qfile.write_text("".join(f"{i} {'P' if i else 'I'} {q}\n" for i, q in enumerate(qs)))
    text = io.StringIO()
    w = csv.writer(text, lineterminator="\n")
    w.writerow(("case", "frame_id", "qp", "bytes", *SSE, "change_n"))
    for preset, (profile, extra) in CASES.items():
        logfile = folder / f"{preset}.log"
        with logfile.open("x") as logfile_out:
            subprocess.run([
                "x264", "--preset", preset, "--tune", "zerolatency,psnr", "--threads", "1",
                *extra, "--chroma-qp-offset", "-2", "--input-res", "2560x1440",
                "--input-csp", "i420", "--fps", "120", "--keyint", "infinite", "--no-scenecut",
                "--profile", profile, "--crf", "30", "--qpstep", "51", "--qpmin", "0",
                "--qpmax", "51", "--qpfile", qfile, "--verbose", "--no-progress",
                "-o", folder / f"{preset}.264", folder / "input.yuv",
            ], stdout=logfile_out, stderr=subprocess.STDOUT, check=True)
        assert [float(x) for x in re.findall(r" QP=(\d+\.\d+)", logfile.read_text())] == qs
        codec["measure"](folder, preset)
        lengths = (folder / f"{preset}.length").read_text().splitlines()
        with (folder / f"{preset}.csv").open() as f:
            for r, qp, size in zip(csv.DictReader(f), qs, lengths, strict=True):
                w.writerow((preset, r["frame_id"], qp, int(size) + 6, *(r[k] for k in SSE), r["change_n"]))
    (folder / "early.csv.gz").write_bytes(gzip.compress(text.getvalue().encode(), mtime=0))


def check(folder):
    with gzip.open(HERE / "codec.csv.gz", "rt") as f:
        base = [r for r in csv.DictReader(f) if r["case"] == "original"]
    with gzip.open(folder / "early.csv.gz", "rt") as f:
        rows = list(csv.DictReader(f))
    assert len(base) == 705 and len(rows) == len(CASES) * len(base)
    print("预设 全程原片 起步53帧 末374帧 五组误差增大帧数(Y/变化Y/静止Y/U/V) 首次增大")
    for preset in CASES:
        items = [row for row in rows if row["case"] == preset]
        for i, (a, b) in enumerate(zip(base, items, strict=True), 8):
            assert int(a["frame_id"]) == int(b["frame_id"]) == i
            assert int(b["qp"]) == planned(int(a["qp"]))
            assert i < 61 or int(a["qp"]) == int(b["qp"]) == 30
            assert int(b["change_sse"]) + int(b["still_sse"]) == int(b["y_sse"])
            assert all(int(b[k]) >= 0 for k in SSE) and int(b["bytes"]) > 6
            assert a["change_n"] == b["change_n"]
        sizes = [int(r["bytes"]) for r in items]
        worse = [[int(b["frame_id"]) for a, b in zip(base, items)
                  if int(b[k]) > int(a[k])] for k in SSE]
        first = min((i for group in worse for i in group), default="-")
        print(preset, sum(sizes), sum(sizes[:53]), sum(sizes[-374:]), list(map(len, worse)), first)
        if preset == "slow":
            assert not any(worse) and sum(sizes[-374:]) <= 6_285_623


if __name__ == "__main__":
    output = HERE if len(sys.argv) == 1 else Path(sys.argv[1]).resolve()
    if len(sys.argv) > 1:
        regenerate(output)
    check(output)
