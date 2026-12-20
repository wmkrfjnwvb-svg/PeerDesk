"""Offline, numeric-only replay of historical text samples. Python 3.10+."""
import argparse
import csv
from collections import Counter
from datetime import datetime
import gzip
import io
import os
from pathlib import Path
import re
import sys

SEEDS = Path(__file__).resolve().parents[1] / "seeds"
sys.path.insert(0, str(SEEDS))
import legacy

FIELDS = ("source series side elapsed_ms isolated frames video_kbps wire_kbps target_kbps "
          "fps_cap encode_ms rtt_ms gap_ms captured read_count reopen_count queue_ms pending_kb lost_frames "
          "retries requests quic_lost congestion_events decode_mean_ms decode_max_ms decode_count "
          "assembly_mean_ms assembly_max_ms bad_frames activity").split()
SOURCE = re.compile(r"L[0-9]{4}|N[0-9]{3}|N2|Y0[1-8]")
DETAIL = {
    "wire_kbps": "线上", "target_kbps": "目标", "encode_ms": "编码", "fps_cap": "帧率上限",
    "gap_ms": "最长间隔", "lost_frames": "丢失", "retries": "重传", "bad_frames": "坏帧",
}
def require(condition):
    if not condition:
        raise ValueError("source, clock or numeric schema mismatch")


def table(path):
    opener = gzip.open if path.suffix == ".gz" else open
    with opener(path, "rt", encoding="utf8", newline="") as f:
        yield from csv.DictReader(f)


def normalized(row):
    require(SOURCE.fullmatch(row["source"]) and set(row) <= set(FIELDS))
    out = {"source": row["source"]}
    for k, value in row.items():
        if k == "source" or value == "":
            continue
        require(re.fullmatch(r"[0-9]{1,12}(?:\.[0-9]{1,3})?", str(value)))
        out[k] = float(value) if "." in str(value) else int(value)
    require(out["side"] in (0, 1) and out["isolated"] in (0, 1))
    require(out["activity"] in (0, 1, 2))
    require(all(isinstance(out[k], int) for k in
                ("side", "series", "elapsed_ms", "frames", "rtt_ms", "video_kbps")))
    return out


def archived(root):
    owners = {}
    for r in table(root / "sources.csv"):
        if r["kind"] == "log" and r["first"] == "1":
            for isolated, label in enumerate(("series", "isolated")):
                for key in r[label].split():
                    require(key not in owners and re.fullmatch(r"L[0-9]{4}", r["seed"]))
                    owners[key] = r["seed"], isolated
    for isolated, name in enumerate(("series.csv.gz", "mixed.csv.gz")):
        for r in table(root / name):
            source, expected = owners[r["series"]]
            require(expected == isolated)
            yield dict(r, source=source, isolated=isolated, activity=0)


def grab(row, text, pattern, keys):
    match = re.search(pattern, text)
    if match:
        row.update(zip(keys.split(), match.groups()))


def detail(row, text):
    if row["side"] == 0:
        if text.startswith("采集 新画面 "):
            grab(row, text, r"新画面 (\d+) 帧，读取 (\d+) 次", "captured read_count")
            grab(row, text, r"出错重开 (\d+) 次", "reopen_count")
            if (row.get("captured") == "0" and int(row.get("read_count", 0)) > 0
                    and row.get("reopen_count") == "0"):
                row["activity"] = 1
        elif text.startswith("码率估计 最近反馈"):
            grab(row, text, r"排队 (\d+) ms", "queue_ms")
        elif text.startswith("发送端 每帧预算"):
            grab(row, text, r"排队待发 (\d+) KB", "pending_kb")
            grab(row, text, r"收到重传请求 (\d+) 片", "requests")
    elif text.startswith("接收端 收齐 "):
        grab(row, text, r"解码 ([\d.]+)/([\d.]+) ms（(\d+) 次）",
             "decode_mean_ms decode_max_ms decode_count")
        grab(row, text, r"收齐用时 平均 ([\d.]+) ms、最长 ([\d.]+) ms",
             "assembly_mean_ms assembly_max_ms")
        grab(row, text, r"发出重传请求 (\d+) 片", "requests")
    if text.startswith("QUIC "):
        grab(row, text, r"网络丢包 (\d+) 个", "quic_lost")
        grab(row, text, r"拥塞事件 (\d+) 次", "congestion_events")


def parse(data, source):
    row = start = stamp = None
    series = 0
    for line in data.splitlines():
        if "stats: " not in line:
            continue
        text = line.split("stats: ", 1)[1]
        match = legacy.STATS.match(text)
        if not match and row is None:
            continue
        require(re.fullmatch(r"\d{4}-\d\d-\d\d \d\d:\d\d:\d\d\.\d{3}Z", line[:24]))
        now = datetime.fromisoformat(line[:23])
        if match:
            side = int(match[1] == "接收")
            if row:
                yield row
            if not row or row["side"] != side or now <= stamp or (now-stamp).total_seconds() > 2:
                series += 1
                start = now
            stamp = now
            row = dict(source=source, series=series, side=side, isolated=0, activity=0,
                       elapsed_ms=round((now-start).total_seconds()*1000),
                       frames=match[2], video_kbps=match[3], rtt_ms=match[4])
            for key, label in DETAIL.items():
                grab(row, text, label + r" (\d+)", key)
        elif 0 <= (now-stamp).total_seconds() < 1:
            detail(row, text)
    if row:
        yield row


def documents(extra):
    seen = set()
    for _, data in legacy.logs():
        text = data.decode("utf8", "replace")
        key = tuple(legacy.STATS.findall(text))
        require(key)
        if key not in seen:
            seen.add(key)
            yield f"N{len(seen):03}", text
    require(len(seen) == 36)
    if extra:
        paths = sorted(extra.glob("*.log"))
        require(len(paths) == 16 and all(p.is_file() and not p.is_symlink() for p in paths))
        for i, p in enumerate(paths[8:], 1):
            yield f"Y{i:02}", p.read_text("utf8", "replace")


def mobile():
    series = 0
    keys = "frames captured video_kbps wire_kbps rtt_ms requests retries skipped queue_ms quic_lost udp_tx udp_rx".split()
    for line in (legacy.DATA / "real-4g-mac-2026-11-28-per-second.txt").read_text().splitlines():
        if line.startswith("时间 "):
            series += 1
            start = None
        elif line and not line.startswith("#"):
            at, *values = line.split()
            require(series and len(values) == len(keys))
            now = datetime.strptime(at, "%H:%M:%S")
            start = start or now
            yield dict(source="N2", series=series, side=0, isolated=0, activity=0,
                       elapsed_ms=int((now-start).total_seconds()*1000),
                       **{k:v for k,v in zip(keys, values) if k in FIELDS and v != "-"})


def flags(r):
    # Same triage thresholds as seeds/index.py. Gap alone never proves motion.
    if r["rtt_ms"] >= 80:
        yield 1
    if r["frames"] and r.get("encode_ms", 0) >= 33:
        yield 2
    if r.get("gap_ms", 0) >= 250:
        yield 3
    if r.get("queue_ms", 0) >= 40:
        yield 4
    if r.get("decode_count") and r.get("decode_mean_ms", 0) >= 25:
        yield 5
    if r.get("quic_lost", 0) > 0:
        yield 6
    if r.get("assembly_mean_ms", 0) >= 80:
        yield 7
    if r["activity"] == 2 and not r["isolated"] and r["frames"] < 25:
        yield 8


def replay(rows, output):
    issues = csv.writer(output, lineterminator="\n")
    issues.writerow("source series side run isolated code first_ms last_ms samples".split())
    open_flags = {}
    key = last = None
    run = 0
    for raw in rows:
        r = normalized(raw)
        current = tuple(r[k] for k in ("source", "series", "side"))
        t = r["elapsed_ms"]
        reset = current != key or r["isolated"] or not 0 < t-last <= 2000
        active = set(flags(r))
        for code in list(open_flags):
            if reset or code not in active:
                issues.writerow(open_flags.pop(code))
        if reset:
            run += 1
        for code in sorted(active):
            event = open_flags.setdefault(code, [*current, run, r["isolated"], code, t, t, 0])
            event[-2] = t
            event[-1] += 1
        last, key = t, current
    issues.writerows(open_flags.values())


def extract(args):
    counts = Counter()
    peak_rtt = Counter()
    errors = Counter()
    def samples():
        yield from archived(args.metrics)
        for source, data in documents(args.extra):
            for i, pattern in enumerate((r"剪贴板.*?(?:失败|错误)", r"打洞.*?(?:失败|错误|超时)"), 1):
                errors[i] += sum(1 for _ in re.finditer(pattern, data))
            yield from parse(data, source)
        yield from mobile()
    path = args.out / "timeline.csv.gz"
    with path.open("xb") as raw, gzip.GzipFile(filename="", mode="wb", fileobj=raw, mtime=0) as gz, io.TextIOWrapper(gz, newline="") as f:
        w = csv.DictWriter(f, fieldnames=FIELDS, lineterminator="\n")
        w.writeheader()
        for sample in samples():
            row = normalized(sample)
            counts[row["source"]] += 1
            peak_rtt[row["source"]] = max(peak_rtt[row["source"]], row["rtt_ms"])
            w.writerow(row)
    expected = {r["source"]:int(r["samples"]) for r in table(SEEDS / "index.csv") if r["source"].startswith("L")}
    expected.update({r["source"]:int(r["tx_samples"])+int(r["rx_samples"]) for r in table(SEEDS / "legacy.csv")})
    if args.extra:
        expected.update({r["source"]:int(r["samples"]) for r in table(SEEDS / "extra.csv") if r["kind"]=="text"})
        for r in table(SEEDS / "extra.csv"):
            if r["kind"] == "text":
                require(peak_rtt[r["source"]] == int(r["rtt_max_ms"]))
    expected["N2"] = 148
    require(Counter(expected) == counts)
    with (args.out / "counts.csv").open("x") as f:
        w = csv.writer(f, lineterminator="\n")
        w.writerow(["source", "samples"])
        w.writerows(sorted(expected.items()))
    with (args.out / "errors.csv").open("x") as f:
        f.write("documents,clipboard_lines,punch_lines\n")
        f.write(f"{44 if args.extra else 36},{errors[1]},{errors[2]}\n")
    return path


def main():
    os.umask(0o077)
    p = argparse.ArgumentParser()
    src = p.add_mutually_exclusive_group(required=True)
    src.add_argument("--metrics", type=Path)
    src.add_argument("--replay", type=Path)
    p.add_argument("--extra", type=Path)
    p.add_argument("--out", required=True, type=Path)
    args = p.parse_args()
    args.out.mkdir(mode=0o700, parents=True, exist_ok=True)
    require(not args.out.is_symlink() and not any(args.out.iterdir()))
    path = args.replay or extract(args)
    with (args.out / "issues.csv").open("x") as f:
        replay(table(path), f)


if __name__ == "__main__":
    main()
