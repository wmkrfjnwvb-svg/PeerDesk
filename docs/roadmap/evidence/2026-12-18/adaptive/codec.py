"""独立单帧进出 H.264 编码成本对照。只用合成视频。"""
import csv
import gzip
import io
from pathlib import Path
import re
import subprocess
import sys

HERE = Path(__file__).resolve().parent
PAIRS = HERE / "../../2026-12-17/entropy/pair.csv.gz"
SSE = ("y_sse", "change_sse", "still_sse", "u_sse", "v_sse")
CASES = {
    "veryfast-baseline": ("veryfast", "baseline", ""),
    "superfast-main": ("superfast", "main", ""),
    "veryfast-main": ("veryfast", "main", ""),
    "fast-main": ("fast", "main", ""),
    "medium-main": ("medium", "main", ""),
    "slow-main": ("slow", "main", ""),
    "veryfast-high": ("veryfast", "high", ""),
    "fast-high": ("fast", "high", ""),
    "medium-high": ("medium", "high", ""),
    "subme": ("veryfast", "main", "--subme 6"),
    "trellis": ("veryfast", "main", "--trellis 1"),
    "both": ("veryfast", "main", "--subme 6 --trellis 1"),
    "trellis2": ("fast", "main", "--trellis 2"),
    "chroma": ("fast", "main", "--trellis 2 --chroma-qp-offset -1"),
    "light": ("fast", "main", "--ref 1 --subme 8 --trellis 2 --chroma-qp-offset -1"),
    "fine": ("slow", "main", "--chroma-qp-offset -1"),
    "light2": ("fast", "main", "--ref 1 --subme 8 --trellis 2 --chroma-qp-offset -2"),
    "rdo": ("veryfast", "main", "--subme 8 --trellis 1 --chroma-qp-offset -2"),
    "fine2": ("slow", "main", "--chroma-qp-offset -2"),
}


def pairs():
    with gzip.open(PAIRS, "rt") as stream:
        return list(csv.DictReader(stream))


def measure(folder, case):
    """FFmpeg 以原始次序回解。逐行使用可见区域，同位置亮度值变化的算变化区。"""
    import numpy as np

    packet = folder / f"{case}.264"
    lengths = subprocess.check_output([
        "ffprobe", "-v", "error", "-select_streams", "v:0",
        "-show_entries", "packet=size", "-of", "csv=p=0", packet,
    ], text=True)
    (folder / f"{case}.length").write_text(lengths)
    n = 2560 * 1440
    size = n * 3 // 2
    last = None
    with (folder / "input.yuv").open("rb") as src, (folder / f"{case}.csv").open("x") as f:
        w = csv.writer(f, lineterminator="\n")
        w.writerow(("frame_id", *SSE, "change_n"))
        with subprocess.Popen([
            "ffmpeg", "-v", "error", "-threads", "2", "-r", "120", "-f", "h264", "-i", packet,
            "-fps_mode", "passthrough", "-pix_fmt", "yuv420p", "-f", "rawvideo", "-",
        ], stdout=subprocess.PIPE) as proc:
            for i in range(8, 713):
                a = np.frombuffer(src.read(size), np.uint8)
                b = np.frombuffer(proc.stdout.read(size), np.uint8)
                assert a.size == b.size == size
                changed = np.ones(n, bool) if last is None else a[:n] != last
                last = a[:n]
                error = np.square(a.astype(np.int32) - b)
                y = error[:n].sum(dtype=np.int64)
                moving = error[:n].sum(where=changed, dtype=np.int64)
                w.writerow((i, y, moving, y - moving, error[n:n+n//4].sum(dtype=np.int64),
                            error[n+n//4:].sum(dtype=np.int64), changed.sum()))
            assert not proc.stdout.read(1) and proc.wait() == 0
            assert not src.read(1)


def regenerate(folder):
    rows = pairs()
    with (folder / "input.yuv").open("xb") as f:
        subprocess.run([folder / "source", folder / "original.264"],
                       input=gzip.decompress(PAIRS.read_bytes()), stdout=f, check=True)
    qps = folder / "qps.txt"
    qps.write_text("".join(f"{i} {'P' if i else 'I'} {x['qp']}\n" for i, x in enumerate(rows)))
    measure(folder, "original")
    for name, (preset, profile, extra) in CASES.items():
        case = "fix-" + name
        with (folder / f"{case}.log").open("x") as log:
            subprocess.run([
                "x264", "--preset", preset, "--tune", "zerolatency,psnr", "--threads", "1",
                *extra.split(), "--input-res", "2560x1440", "--input-csp", "i420",
                "--fps", "120", "--keyint", "infinite", "--no-scenecut", "--profile", profile,
                "--crf", "30", "--qpstep", "51", "--qpmin", "0", "--qpmax", "51",
                "--qpfile", qps, "--verbose", "--no-progress", "-o", folder / f"{case}.264",
                folder / "input.yuv",
            ], stdout=log, stderr=subprocess.STDOUT, check=True)
        measure(folder, case)
    collect(folder)


def collect(folder):
    ref = pairs()
    text = io.StringIO()
    w = csv.writer(text, lineterminator="\n")
    w.writerow(("case", "frame_id", "qp", "bytes", *SSE, "change_n"))
    for name in ("original", *CASES):
        case = "fix-" + name if name != "original" else name
        with (folder / f"{case}.csv").open() as f:
            table = list(csv.DictReader(f))
        sizes = [int(x) + 6 for x in (folder / f"{case}.length").read_text().splitlines()]
        qps = [int(r["qp"]) for r in ref]
        if name != "original":
            log = (folder / f"{case}.log").read_text()
            assert [float(x) for x in re.findall(r" QP=(\d+\.\d+)", log)] == qps
        assert len(table) == len(sizes) == len(ref) == 705
        for r, base, qp, length in zip(table, ref, qps, sizes):
            assert r["frame_id"] == base["frame_id"]
            w.writerow((name, r["frame_id"], qp, length, *(r[k] for k in SSE), r["change_n"]))
    (folder / "codec.csv.gz").write_bytes(gzip.compress(text.getvalue().encode(), mtime=0))


def check(folder):
    ref = pairs()
    with gzip.open(folder / "codec.csv.gz", "rt") as f:
        rows = list(csv.DictReader(f))
    assert len(rows) == 705 * (len(CASES) + 1)
    base = rows[:705]
    for a, b in zip(base, ref):
        assert a["bytes"] == b["baseline_bytes"] and a["y_sse"] == b["baseline_y_sse"]
    print("组名 末段原片字节 全程亮度退步帧 末段退步帧(Y/变化Y/静止Y/U/V)")
    for name in ("original", *CASES):
        items = [r for r in rows if r["case"] == name]
        assert len(items) == 705
        for r, a, b in zip(items, base, ref):
            assert (r["frame_id"], r["qp"]) == (b["frame_id"], b["qp"])
            assert int(r["change_sse"]) + int(r["still_sse"]) == int(r["y_sse"])
            assert r["change_n"] == a["change_n"]
        tail = sum(int(r["bytes"]) for r in items[-374:])
        worse = [[x["frame_id"] for x, a in zip(items, base) if int(x[k]) > int(a[k])] for k in SSE]
        counts = [sum(int(i) >= 339 for i in group) for group in worse]
        print(name, tail, len(worse[0]), counts)


if __name__ == "__main__":
    if len(sys.argv) == 1:
        check(HERE)
    else:
        out = Path(sys.argv[1]).resolve()
        regenerate(out)
        check(out)
