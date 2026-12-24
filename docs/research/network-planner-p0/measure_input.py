"""同一测试程序按 AB、BA 顺序独立测量。保留全部操作，按最近秩汇总，不抵扣计时抖动。"""
import argparse
import csv
import hashlib
from math import ceil
import os
from pathlib import Path
import re
import subprocess
import time


def run(binary, out, case, repeat):
    out.mkdir(parents=True, exist_ok=False)
    (out / "binary.sha256").write_text(hashlib.sha256(binary.read_bytes()).hexdigest() + "\n")
    for n in range(1, repeat + 1):
        for mode in (["off", "on"] if n % 2 else ["on", "off"]):
            path = out / f"{mode}-{case}{n}.log"
            with path.open("x", encoding="utf-8") as log:
                start = last = time.monotonic_ns()
                gaps = []
                with subprocess.Popen(
                    [binary, "--ignored", "--exact", "--nocapture", f"{case}_rtt40"],
                    stdout=log, stderr=subprocess.STDOUT,
                    env=dict(os.environ, PEERDESK_FOREGROUND=str(int(mode == "on"))),
                ) as task:
                    while task.poll() is None:
                        time.sleep(0.002)
                        now = time.monotonic_ns()
                        if now - last > 10_000_000:
                            gaps.append((round((last - start) / 1e6, 2), round((now - last) / 1e6, 2)))
                        last = now
                    print("watchdog", gaps, file=log)
                    if task.returncode:
                        raise RuntimeError(f"{path} 测试失败，请先查首处差异")


def rank(values, fraction):
    return sorted(values)[ceil(len(values) * fraction) - 1]


def summarize(out, case, repeat):
    rows = []
    for mode in ["off", "on"]:
        totals = []
        pickup = []
        quality = []
        for n in range(1, repeat + 1):
            log = (out / f"{mode}-{case}{n}.log").read_text(encoding="utf-8")
            report = re.search(r"rtt_us=(\d+) delivered=(\d+) expired=(\d+) bad=(\d+) bytes=(\d+)", log)
            samples = [s[7:].split(",") for s in log.splitlines() if s.startswith("sample=")]
            if not report or "test result: ok" not in log or [int(r[0]) for r in samples] != list(range(1, 73)):
                raise ValueError(f"不完整 {mode}-{case}{n}")
            checks = re.findall(r"input_polls=(\d+) input_hits=(\d+) refine_holds=(\d+)", log)
            counts = [sum(int(c[i]) for c in checks) for i in range(3)]
            for sample in samples:
                # 四段分别取整微秒，总和最多相差 3 微秒。
                if int(sample[6]) - sum(map(int, sample[2:6])) not in range(4):
                    raise ValueError(sample)
                rows.append([case, mode, n, *report.groups(), *counts, *sample])
                totals.append(int(sample[6]))
                pickup.append(int(sample[4]))
                quality.append(float(sample[7]))
        print(case, mode, len(totals), "pickup_us", *[rank(pickup, q) for q in (.5, .95)],
              "total_us", *[rank(totals, q) for q in (.5, .95, 1)],
              ">200ms", sum(t > 200_000 for t in totals), "psnr_db", *[rank(quality, q) for q in (.1, .5)])
    with (out / f"{case}.csv").open("w", encoding="utf-8", newline="") as csv_file:
        w = csv.writer(csv_file, lineterminator="\n")
        w.writerow("case mode round rtt_us delivered expired bad video_bytes polls hits holds id offset_us up_us draw_us pickup_us downstream_us total_us psnr_db".split())
        w.writerows(rows)
    half = len(rows) // 2
    print("later", sum(int(b[-2]) > int(a[-2]) for a, b in zip(rows, rows[half:])),
          "quality_lower", sum(float(b[-1]) < float(a[-1]) for a, b in zip(rows, rows[half:])))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("case", choices=["pull", "callback"])
    parser.add_argument("out", type=Path)
    parser.add_argument("--binary", type=Path, help="省略时只读已有日志")
    parser.add_argument("--repeat", type=int, default=2)
    args = parser.parse_args()
    if args.repeat < 1:
        parser.error("repeat 必须大于零")
    if args.binary:
        run(args.binary.resolve(), args.out, args.case, args.repeat)
    summarize(args.out, args.case, args.repeat)
