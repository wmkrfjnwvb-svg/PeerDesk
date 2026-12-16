"""从仓库内的公开输入复建 2026-12-16 的性能摸排。仅用 Python 标准库。"""
import argparse
import csv
import gzip
import hashlib
import io
import math
from pathlib import Path
import re
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[4]
OLD = ROOT / "crates/e2e/bench/mmsys-startup/observations/replay-4fc78650"
SIZES = {720: 1280, 1080: 1920, 1440: 2560, 2160: 3840}
ACTIONS = {
    "office": (("typing", 2), ("scrolling", 2), ("dragging", 2)),
    "design": (("dragging", 2), ("switching", 1), ("idle", 3)),
    "video": (("video", 6),),
    "fast": (("video", 6),),
}
# 同一窗口的帧率不同会改变内容推进速度。fast 只是高刷视频压力。
PROFILES = {"office": 60, "design": 60, "video": 30, "fast": 144}
ACCESS = [(720, 60, 15), (1080, 60, 25), (1440, 120, 35), (2160, 120, 45),
          (1080, 240, 55), (1080, 360, 55)]
PANEL = (30, 60, 120, 144, 240, 360)


def read(path):
    opener = gzip.open if path.suffix == ".gz" else open
    with opener(path, "rt", encoding="utf-8", newline="") as f:
        yield from csv.DictReader(f)


def external():
    for row in read(OLD / "external-worlds.csv.gz"):
        key, body = row["world_hash"], row["world"]
        if not re.fullmatch("[0-9a-f]{16}", key) or hashlib.sha256(body.encode()).hexdigest() != row["sha256"]:
            raise ValueError(key)
        yield key, body
    by_sa = OLD / "by-sa/b464639f2003a6ee.world"
    yield by_sa.stem, by_sa.read_text(encoding="ascii")


def development():
    return {r["name"].split("-", 2)[1]: r["world_hash"] for r in read(OLD / "extra.csv.gz")}


def link(i, ms, mbps, rtt, jitter, loss=0):
    return (f"link.{i} at={ms*1000} delay_us={rtt*500} jitter_us={jitter} fifo_jitter=0 "
            f"batch_us=0 loss_permille={loss} rate_bps={mbps*1000000} "
            "max_queue_us=200000 up=1 spikes=- doze=- busy=-")


def networks():
    archived = dict(external())
    return {
        "lan": [link(0, 0, 300, 2, 0)],
        "broadband": [link(0, 0, 30, 30, 1000)],
        "wifi": [link(0, 0, 40, 12, 3000), link(1, 1500, 6, 50, 12000, 20),
                 link(2, 3500, 40, 12, 3000)],
        "rome4g": archived["cc1f68611f6f73a4"].split("links 7\n")[1].splitlines(),
        "target5g": archived["94e73891bb80bc5f"].split("links 7\n")[1].splitlines(),
        "starlink": archived["8db36a7beb3656ac"].split("links 7\n")[1].splitlines(),
    }


def scenario(network, task, height, fps, seed, links):
    name = f"{network}-{task}-{height}p{fps}-s{seed}"
    moves = ACTIONS[task]
    lines = ["world 1", f"name {name}", f"width {SIZES[height]}", f"height {height}",
             f"fps {fps}", "codec h264", "byte_model default", "encode_time openh264-office/7000",
             "rng_layout 1", f"seed {seed}", "estimator frame-v1", "profile wireless",
             "policy office", "start_bps 1000000", "max_bps 30000000", "pacing 0", "fec rs",
             "start_probe 1", "probe_ids 1", f"phases {len(moves)}"]
    for i, (action, seconds) in enumerate(moves):
        lines.append(f"phase.{i} action={action} frames={seconds*fps}")
    return name, "\n".join([*lines, f"links {len(links)}", *links, ""])


def matrix():
    links = networks()
    for network, path in links.items():
        for task, fps in PROFILES.items():
            for seed in (1, 2, 3):
                yield scenario(network, task, 1080, fps, seed, path)
    for height in SIZES:
        for fps in (24, 30, 60, 120, 144, 240, 360):
            if height == 1080 and fps in (30, 144):
                continue  # 上表已包含同一输入。
            task = "video" if fps <= 60 else "fast"
            yield scenario("lan", task, height, fps, 1, links["lan"])
    for height, fps, mbps in ACCESS:
        yield scenario("access", "video", height, fps, 1, [link(0, 0, mbps, 30, 1000)])


def parameters(body):
    fields = dict(line.split(" ", 1) for line in body.splitlines() if line and not line.startswith("#"))
    count = sum(map(int, re.findall(r" frames=(\d+)", body)))
    return dict(name=fields["name"], width=int(fields["width"]), height=int(fields["height"]),
                source_fps=int(fields["fps"]), duration_us=count*(1_000_000//int(fields["fps"])))


def office_access():
    for height, mbps in [(720, 3), (1080, 5), (2160, 15)]:
        yield scenario("rdp", "office", height, 30, 1, [link(0, 0, mbps, 30, 1000)])


def quantile(values, percent):
    if not values:
        return "NA"
    return sorted(values)[(len(values)*percent-1)//100]


def updates(times, hz, end):
    # 每幅只进入首个可能显示它的刷新拍。同拍只计最后一幅，窗口外不补拍。
    ticks = {(t*hz+999_999)//1_000_000 for t in times}
    return sum(tick*1_000_000//hz < end for tick in ticks)


def clarity(samples):
    def first(threshold, start=0):
        return next((t for t, db in samples if t >= start and db >= threshold), "NA")

    t36, t38 = first(36), first(38)
    drop = "NA" if t36 == "NA" else next((t for t, db in samples if t > t36 and db < 36), "NA")
    return t36, t38, drop, first(36, drop) if drop != "NA" else "NA"


def generate(folder, lane):
    folder.mkdir(parents=True, exist_ok=False)
    if lane != "extra":
        for name, body in {"ext": external, "matrix": matrix, "rdp": office_access}[lane]():
            with (folder / (name + ".world")).open("xb") as f:
                f.write(body.encode("ascii"))
        return
    ids = development()
    # 用原世界哈希命名，batch 读入时强制核对文件内容。
    subprocess.run([sys.executable, "-I", ROOT/"scripts/mmsys_worlds.py", "--catalog",
                    ROOT/"crates/e2e/traces/mmsys24/dev", "--cases", ",".join("ms24-"+n for n in ids),
                    "--out", folder/"inputs", "--workload", "startup", "--rtt-ms", "180",
                    "--sizes", "1440x900", "--seconds", "10", "--fps", "30", "--encode-us",
                    "150000"], check=True)
    for r in read(folder/"inputs/manifest.csv"):
        (folder/"inputs"/r["file"]).rename(folder/(ids[r["capacity_case"][5:]]+".world"))


EVENTS = ("frame_id", "captured_us", "encoded_us", "shown_us", "width", "height", "luma_psnr_db")
LOGS = ("network.csv.gz", "opportunities.csv", "feedback.csv", "pacing.csv", "arrivals.csv",
        "debug.csv", "encode.log", "measures.csv", "trace.txt", "phases.txt")
SPLIT = "b464639f2003a6ee"
TOTALS = {"start400": 400, "extra": 3616, "ext": 662, "office": 20, "fps": 35,
          "matrix": 104, "rdp": 3}


def displayed(folder):
    rows = {r["frame_id"]: r for r in read(folder/"frames.csv") if r["shown_us"] != "NA"}
    order = [(r["frame_id"], r["at_us"]) for r in read(folder/"debug.csv") if r["event"] == "display"]
    if len(order) != len(rows) or any(rows[k]["shown_us"] != t for k, t in order):
        raise ValueError(f"{folder}: 显示事件与逐帧表不一致")
    return [rows[k] for k, _ in order]


def frame_stats(frames, spec):
    duration = spec["duration_us"]
    times = [int(f["shown_us"]) for f in frames]
    scores = [float(f["luma_psnr_db"]) for f in frames]
    if sorted(times) != times or any(not math.isfinite(db) for db in scores):
        raise ValueError(spec["name"])
    latency = [t-int(f["captured_us"]) for t, f in zip(times, frames)]
    if any(t < 0 for t in latency):
        raise ValueError(spec["name"] + " 显示早于开编")
    gaps = [b-a for a, b in zip(times, times[1:])]
    native = sum((f["width"], f["height"]) == (str(spec["width"]), str(spec["height"])) for f in frames)
    t36, t38, drop, back = clarity(list(zip(times, scores)))
    values = dict(shown=len(frames), shown_fps=round(len(times)*1e6/duration, 4),
                  native=native, unknown_size=sum(f["width"] == "NA" for f in frames),
                  first_us=times[0] if times else "NA", first_db=scores[0] if times else "NA",
                  first36_us=t36, first38_us=t38, drop36_us=drop, back36_us=back,
                  final_db=scores[-1] if times else "NA", db_p10=quantile(scores, 10),
                  db_p50=quantile(scores, 50), under150ms=sum(v < 150000 for v in latency))
    for kind, seq in [("display", latency), ("interval", gaps)]:
        for pct in (50, 95, 99):
            values[f"{kind}_p{pct}_us"] = quantile(seq, pct)
    values.update({f"updates_{hz}hz": updates(times, hz, duration) for hz in PANEL})
    return values


def extract(folder, spec):
    row, = read(folder/"result.csv")
    if row["world_hash"] != folder.name or row["name"] != spec["name"] or row["error"]:
        raise ValueError(folder)
    for log in LOGS:
        if not (folder/log).stat().st_size:
            raise ValueError(f"{folder}/{log} 为空")
    shown = displayed(folder)
    rate = round(int(row["sent_bytes"])*8/spec["duration_us"], 5)
    result = {**row, **spec, **frame_stats(shown, spec), "mbps": rate}
    events = [[folder.name]+[r[k] for k in EVENTS] for r in shown]
    return result, events


def gz(path):
    return io.TextIOWrapper(gzip.GzipFile(path, "xb", mtime=0), encoding="utf-8", newline="")


def collect(folder, inputs, outputs, count, by_sa=False):
    specs = {}
    for root in inputs:
        for path in root.glob("*.world"):
            if (path.stem == SPLIT) != by_sa:
                continue
            spec = parameters(path.read_text(encoding="ascii"))
            if spec["name"] in specs:
                raise ValueError("重复输入 " + spec["name"])
            specs[spec["name"]] = spec
    files = sorted(p for root in outputs for p in root.glob("*/result.csv")
                   if (p.parent.name == SPLIT) == by_sa)
    if len(files) != count or len(specs) != count or len({p.parent.name for p in files}) != count:
        raise ValueError(f"{folder}: 预期 {count} 场，输入 {len(specs)} 份，结果 {len(files)} 份")
    folder.mkdir(parents=True, exist_ok=False)
    with gz(folder/"results.csv.gz") as table, gz(folder/"shown.csv.gz") as pics:
        writer = csv.writer(pics, lineterminator="\n")
        writer.writerow(["world_hash", *EVENTS])
        for i, path in enumerate(files):
            record, = read(path)
            spec = specs.pop(record["name"])
            row, events = extract(path.parent, spec)
            if i == 0:
                summary = csv.DictWriter(table, fieldnames=list(row), lineterminator="\n")
                summary.writeheader()
            summary.writerow(row)
            writer.writerows(events)
    print(folder.name, count, flush=True)


def archive(job, out):
    for lane, count in TOTALS.items():
        source = job/"suite"/lane if lane in ("office", "fps") else job/lane
        logs = [job/("log-"+lane)]
        if lane == "extra":
            logs = sorted(job.glob("log-extra*"))
        if lane == "matrix":
            logs.append(job/"log-probe")
        if lane == "ext":
            # CC BY-SA 的单独记录与其他来源隔离。
            collect(out/"by-sa", [source], logs, 1, by_sa=True)
            count -= 1
        collect(out/lane, [source], logs, count)


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("lane", choices=["matrix", "extra", "ext", "rdp", "collect"])
    p.add_argument("folder", type=Path)
    p.add_argument("--out", type=Path)
    args = p.parse_args()
    if args.lane == "collect":
        if not args.out:
            p.error("collect 需要 --out")
        archive(args.folder, args.out)
    else:
        generate(args.folder, args.lane)


if __name__ == "__main__":
    main()
