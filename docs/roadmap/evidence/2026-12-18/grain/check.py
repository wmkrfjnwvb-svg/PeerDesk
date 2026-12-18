"""从逐帧表复核，或在单独目录用同一批 I420 重新运行。仅限合成画面。"""
import csv
import gzip
import hashlib
from pathlib import Path
import subprocess
import sys

HERE = Path(__file__).resolve().parent
PAIR = HERE.parents[1] / "2026-12-17" / "entropy" / "pair.csv.gz"
# 亮度差限、邻点数、过渡时额外下调的 QP、强边增益、平坦区增益、色度差限、首帧渐进
TRIALS = {
    "reference": (0, 4, 0, 0, 0, -1, False),
    "wide": (20, 6, 2, 8, 8, 0, False),
    "protect": (20, 8, 1, 0, 12, 12, False),
    "smooth": (20, 8, 1, 0, 14, 12, False),
    "balance": (20, 8, 2, 2, 14, 12, False),
    "ramp": (20, 8, 2, 0, 14, 12, True),
    "spread": (20, 8, 2, 0, 16, 12, True),
    "soften": (22, 8, 2, 0, 16, 14, True),
    "light": (20, 8, 2, 1, 16, 14, True),
    "soften-fit": (22, 8, 2, 0, 16, 0, True),
    "light-fit": (20, 8, 2, 1, 16, 0, True),
    "even-fit": (20, 8, 0, 8, 8, 0, False),
}
SCORES = ["y_sse", "change_sse", "still_sse", "u_sse", "v_sse", "edge_sse",
          "change_edge_sse", "change_grad_sse", "raw_change_sse"]


def records(name, enc, score):
    with enc.open() as f, score.open() as g:
        for a, b in zip(csv.DictReader(f), csv.DictReader(g), strict=True):
            assert a["frame_id"] == b["frame_id"]
            row = dict(trial=name, **a, change_n=b["change_n"])
            for key in ("filter_us", "encode_us"):
                del row[key]
            yield {**row, **{k: b[k] for k in SCORES}}


def inputs():
    with gzip.open(PAIR, "rt") as f:
        rows = list(csv.DictReader(f))
    assert [int(x["frame_id"]) for x in rows] == list(range(8, 713))
    return rows


def generate(out, cases):
    pairs = inputs()
    src = out / "input.yuv"
    assert src.stat().st_size == 2560 * 1440 * 3 // 2 * len(pairs)
    with (out / "qps.txt").open("w") as f:
        for i, x in enumerate(pairs):
            print(i, "P" if i else "I", x["qp"], file=f)
    subprocess.run(["g++", "-std=c++17", "-O3", HERE / "score.cpp", "-o", out / "score"], check=True)
    for name in cases:
        limit, taps, extra, edge, flat, color, gradual = TRIALS[name]
        stream = out / (name + ".264")
        enc = out / (name + "-encode.csv")
        score = out / (name + "-full.csv")
        with src.open("rb") as f, enc.open("x") as g:
            subprocess.run([out / "grain", *map(str, (limit, taps, extra, edge, flat)), stream,
                            "gradual" if gradual else "flat"], cwd=out, stdin=f, stdout=g, check=True)
        if name == "soften-fit":
            # 从流的第 8–122 帧中仅取最后 60 帧求系数。之后的样本不输入校准程序。
            with subprocess.Popen([
                "ffmpeg", "-loglevel", "error", "-threads", "1", "-f", "h264", "-i", stream,
                "-frames:v", "115", "-fps_mode", "passthrough", "-pix_fmt", "yuv420p",
                "-f", "rawvideo", "-",
            ], stdout=subprocess.PIPE) as decoder:
                fitted = subprocess.check_output([out / "score", "--fit", src], stdin=decoder.stdout)
                assert decoder.wait() == 0 and fitted == (HERE / "weights.txt").read_bytes()
        params = [HERE / "weights.txt"] if name.endswith("-fit") else []
        with score.open("x") as f, subprocess.Popen([
            "ffmpeg", "-loglevel", "error", "-threads", "1", "-f", "h264", "-i", stream,
            "-fps_mode", "passthrough", "-pix_fmt", "yuv420p", "-f", "rawvideo", "-",
        ], stdout=subprocess.PIPE) as decoder:
            subprocess.run([out / "score", src, out / "qps.txt", str(color), *params],
                           stdin=decoder.stdout, stdout=f, check=True)
            assert decoder.wait() == 0
        yield name, list(records(name, enc, score)), hashlib.sha256(stream.read_bytes()).hexdigest()


def check():
    pairs = inputs()
    # 旧图表只给固定画面和 QP。预算逐张取本轮开发配置，差额合计 20 B。
    assert sum(int(x["budget_bytes"]) for x in pairs[331:]) == 6285603
    with gzip.open(HERE.parent / "adaptive" / "game-frames.csv.gz", "rt") as f:
        frames = list(csv.DictReader(f))[7:]
    for old, new in zip(pairs, frames, strict=True):
        assert all(old[k] == new[k] for k in ("frame_id", "captured_us", "qp"))
        assert old["baseline_bytes"] == new["payload_bytes"]
    assert sum(int(x["budget_bytes"]) for x in frames[331:]) == 6285623
    with gzip.open(HERE / "samples.csv.gz", "rt") as f:
        all_rows = list(csv.DictReader(f))
    assert len(all_rows) == len(TRIALS) * len(pairs)
    rows = {name: [r for r in all_rows if r["trial"] == name] for name in TRIALS}
    ref = rows["reference"]
    print("方案 总字节 末段字节 末段超支帧 最大帧 末段最大欠额 期末欠额", *SCORES, "首次展示误差增加")
    for name, trial in rows.items():
        limit, _, extra, _, _, _, gradual = TRIALS[name]
        bad = dict.fromkeys(SCORES, 0)
        first = None
        for i, (r, b, orig) in enumerate(zip(trial, ref, pairs, strict=True)):
            assert r["frame_id"] == orig["frame_id"] and r["change_n"] == b["change_n"]
            assert b["qp"] == orig["qp"] and b["body_bytes"] == orig["baseline_bytes"]
            assert b["y_sse"] == orig["baseline_y_sse"] and b["change_sse"] == b["raw_change_sse"]
            assert int(r["change_sse"]) + int(r["still_sse"]) == int(r["y_sse"])
            qp = int(orig["qp"])
            if limit and i >= 53:
                qp -= 1 + (extra if i == 54 or (i == 53 and not gradual) else 0)
            assert int(r["qp"]) == qp and r["filtered"] == str(bool(limit and i >= 55)).lower()
            for k in SCORES:
                if int(r[k]) > int(b[k]):
                    bad[k] += 1
                    if k != "raw_change_sse" and not first:
                        first = (i + 8, k)
        sizes = [int(x["body_bytes"]) for x in trial]
        above = sum(n > int(x["budget_bytes"]) for n, x in zip(sizes[331:], frames[331:], strict=True))
        high = debt = 0
        for n, frame in zip(sizes[331:], frames[331:], strict=True):
            debt = max(0, debt + n - int(frame["budget_bytes"]))
            high = max(high, debt)
        print(name, sum(sizes), sum(sizes[331:]), above, max(sizes), high, debt,
              *bad.values(), first or "-")
    if len(sys.argv) > 1:
        expected = dict(line.split() for line in (HERE / "streams.sha256").read_text().splitlines())
        for name, sample, digest in generate(Path(sys.argv[1]).resolve(), sys.argv[2:] or TRIALS):
            assert expected[name] == digest, name
            assert sample == rows[name], name
            print(name, "原片与展示计分复算相同", flush=True)


if __name__ == "__main__":
    check()
