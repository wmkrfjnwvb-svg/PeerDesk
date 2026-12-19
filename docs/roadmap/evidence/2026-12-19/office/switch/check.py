"""对照六秒 Wi-Fi 切窗回放。按采集时间识别新画面，不改历史等待指标。"""
import argparse
import csv
import statistics
from pathlib import Path

# 此组输入 60 Hz，先拖动 120 拍，仿真每拍按整数微秒推进。
SWITCH_US = 120 * (1_000_000 // 60)


def read_csv(path):
    with path.open(encoding="utf-8", newline="") as f:
        return list(csv.DictReader(f))


def measure(directory):
    result, = read_csv(directory / "result.csv")
    assert not result["error"] and result["world_hash"] == directory.name
    phases = read_csv(directory / "freshness.csv")
    assert len(phases) == 3 and int(phases[0]["end_us"]) == SWITCH_US
    fresh = (r for r in read_csv(directory / "frames.csv")
             if int(r["captured_us"]) >= SWITCH_US and r["shown_us"] != "NA")
    first = min(fresh, key=lambda row: int(row["shown_us"]))
    return {
        "world": result["world_hash"], "seed": result["seed"],
        "frame": first["frame_id"], "payload": first["payload_bytes"],
        "qp": first["qp"], "psnr": first["luma_psnr_db"],
        "switch_us": int(first["shown_us"]) - SWITCH_US,
        "queue_drop": first["queue_dropped"], "retry_bytes": first["retry_bytes"],
        "end_db": phases[-1]["shown_to_current_db"], "total_bytes": result["sent_bytes"],
        "old_max_ms": result["max_wait_ms"], "blur_ms": result["blurry_ms"],
    }


def collect(base, extra, candidate, path):
    rows = []
    for folder in sorted(candidate.iterdir()):
        if not (folder / "result.csv").is_file():
            continue
        result, = read_csv(folder / "result.csv")
        if not result["name"].startswith("wifi-design-1080p60-s"):
            continue
        old = measure((base if (base / folder.name).exists() else extra) / folder.name)
        new = measure(folder)
        for key in ("world", "seed", "frame", "payload", "qp", "psnr"):
            assert old[key] == new[key], (key, old[key], new[key])
        row = {k: old[k] for k in ("world", "seed", "frame", "payload", "qp", "psnr")}
        for tag, data in (("base", old), ("test", new)):
            row.update({f"{tag}_{k}": v for k, v in data.items() if k not in row})
        rows.append(row)
    rows.sort(key=lambda row: int(row["seed"]))
    assert rows
    with path.open("w", encoding="utf-8", newline="") as stream:
        writer = csv.DictWriter(stream, fieldnames=rows[0], lineterminator="\n")
        writer.writeheader()
        writer.writerows(rows)


def summarize(path):
    rows = read_csv(path)
    assert len({r["world"] for r in rows}) == len(rows) == 9
    assert {int(r["seed"]) for r in rows} == set(range(1, 10))
    for group in (rows[:3], rows[3:], rows):
        print("seeds", ",".join(r["seed"] for r in group))
        for tag in ("base", "test"):
            def values(key):
                return [int(r[f"{tag}_{key}"]) for r in group]
            wait = values("switch_us")
            print(tag, "median_ms", statistics.median(wait) / 1000,
                  "worst_ms", max(wait) / 1000, "first_frame_queue_drop", sum(values("queue_drop")),
                  "first_frame_retry_bytes", sum(values("retry_bytes")), "all_bytes", sum(values("total_bytes")))
        print("faster", sum(int(r["test_switch_us"]) < int(r["base_switch_us"]) for r in group))
        for r in group:
            diff = float(r["test_end_db"]) - float(r["base_end_db"])
            if diff < 0:
                print("lower_end_psnr", r["seed"], round(diff, 3))
            if r["test_blur_ms"] != r["base_blur_ms"]:
                print("blur_ms_change", r["seed"], r["base_blur_ms"], r["test_blur_ms"])


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--archives", nargs=3, type=Path, metavar=("BASE", "EXTRA", "CANDIDATE"))
    cli.add_argument("--csv", type=Path, default=Path(__file__).with_name("results.csv"))
    args = cli.parse_args()
    if args.archives:
        collect(*args.archives, args.csv)
    summarize(args.csv)
