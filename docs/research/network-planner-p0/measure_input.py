"""同一测试程序按 AB、BA 顺序独立测量。保留全部操作，按最近秩汇总，不抵扣计时抖动。"""
import argparse
import csv
import hashlib
from math import ceil, isfinite
import os
from pathlib import Path
import re
import subprocess
import time


def run(binary, out, case, repeat):
    out.mkdir(parents=True, exist_ok=False)
    (out / "binary.sha256").write_text(hashlib.sha256(binary.read_bytes()).hexdigest() + "\n")
    for n in range(1, repeat + 1):
        negotiated = case in ("negotiated", "timer")
        for mode in (["off", "on"] if bool(n % 2) != negotiated else ["on", "off"]):
            base = "timer" if case == "timer" else "callback"
            which = f"{base}_{'b' if mode == 'on' else 'a'}" if negotiated else case
            # 显式协商必须优先于相反的进程默认设置。
            foreground = (mode == "on") != negotiated
            path = out / f"{mode}-{case}{n}.log"
            with path.open("x", encoding="utf-8") as log:
                start = last = time.monotonic_ns()
                gaps = []
                with subprocess.Popen(
                    [binary, "--ignored", "--exact", "--nocapture", f"{which}_rtt40"],
                    stdout=log, stderr=subprocess.STDOUT,
                    env=dict(os.environ, PEERDESK_FOREGROUND=str(int(foreground))),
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
    controls = {}
    misses = []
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
            if case in ("negotiated", "timer"):
                expected = "B" if mode == "on" else "A"
                groups = re.findall(r"ab_group=(\w+) host_ack=(\d+)", log)
                if set(groups) != {(expected, "1")}:
                    raise ValueError(f"协商不一致 {mode}-{case}{n}")
            times = [int(s[6]) for s in samples]
            shown = [int(s[1]) + int(s[6]) for s in samples]
            gaps = [b - a for a, b in zip(shown, shown[1:])]
            over = sum(g > 200_000 for g in gaps)
            psnr = [float(s[7]) for s in samples]
            if not all(map(isfinite, psnr)):
                raise ValueError(f"无效画质 {mode}-{case}{n}")
            p50, p95 = rank(times, .5), rank(times, .95)
            rtt, delivered, expired, bad, _ = map(int, report.groups())
            print(case, mode, n, "rtt_us", rtt, "p50_us", p50, "p95_us", p95,
                  "max_gap_us", max(gaps), "gaps_gt200", over, "gt60", sum(t > 60_000 for t in times))
            if not 35_000 <= rtt <= 45_000 or expired or bad or min(gaps) < 0:
                misses.append((n, mode, "link_or_delivery"))
            if mode == "off":
                controls[n] = delivered, max(gaps), over
            else:
                frames, longest, count = controls[n]
                if p95 > 60_000:
                    misses.append((n, mode, "latency"))
                if rank(psnr, .1) < 43:
                    misses.append((n, mode, "quality_p10"))
                # 相邻操作的首图间隔含输入间隔。只标记要复查的轮次，不能当作动画冻结次数。
                if delivered < frames or max(gaps) > longest or over > count:
                    misses.append((n, mode, "delivery_or_gap"))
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
    lower = sum(float(b[-1]) < float(a[-1]) for a, b in zip(rows, rows[half:]))
    print("later", sum(int(b[-2]) > int(a[-2]) for a, b in zip(rows, rows[half:])),
          "quality_lower", lower, "recheck", misses)
    return not (misses or lower)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("case", choices=["pull", "callback", "negotiated", "timer"])
    parser.add_argument("out", type=Path)
    parser.add_argument("--binary", type=Path, help="省略时只读已有日志")
    parser.add_argument("--repeat", type=int, default=2)
    parser.add_argument("--gate", action="store_true", help="开启组任一轮 P95 超 60 ms 或两组交付、画质需复查时返回 2")
    args = parser.parse_args()
    if args.repeat < 1:
        parser.error("repeat 必须大于零")
    if args.binary:
        run(args.binary.resolve(), args.out, args.case, args.repeat)
    if not summarize(args.out, args.case, args.repeat) and args.gate:
        raise SystemExit(2)
