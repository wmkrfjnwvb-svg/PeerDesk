#!/usr/bin/env python3
"""两个版本在同一批世界文件上的配对比较（批量运行器 `crates/e2e/examples/batch.rs` 的两份 CSV）。

用法：scripts/paired-compare.py 改前.csv 改后.csv [--by-name] [--strict]

按 world_hash 配对（同一个世界、同一个种子），每个量报：两版的均值、差的均值和两倍标准误、
改后更好 / 更差 / 一样的会话数。统计列只用于定位。
--strict 按世界、种子、指标、静止阶段和网络分段检查，任一退化或结果不完整都以非零状态退出。
batch 的动态画质只有汇总值。完整的逐阶段检查使用 compare_desktop_metrics.py 和 desktop_metrics CSV。
--by-name 另外按场景名分组，每组报冻结、最长等待、码率 5% 分位的差。
"""
import argparse
from decimal import Decimal
import csv
import math
import re
import sys

# (列名, 越小越好？, 说明)
METRICS = [
    ("freezes", True, "冻结次数"),
    ("max_wait_ms", True, "最长等待 ms"),
    ("rate_time_p50_kbps", False, "码率中位（按时间）kbps"),
    ("rate_time_p5_kbps", False, "码率 5% 分位（按时间）kbps"),
    ("rate_cuts", True, "降码率次数"),
    ("rate_deep_cuts", True, "降幅过半次数"),
    ("fps_changes", True, "帧率换档次数"),
    ("frames", False, "帧数"),
    ("keyframes", True, "关键帧"),
    ("retransmitted", True, "重传分片"),
    ("sent_bytes", None, "发出字节"),
    # 停下后变清晰：数“变清晰了的停下阶段”和“0.5 秒内变清晰的”，越多越好。不用“用时合计”：没变清晰的阶段是 "-"，
    # 合计里不算，变清晰次数越多的版本合计反而越大（2026-12-04 frame-v1 对比 classic-v1 时这个量尺把好的判成了差的）
    ("shown_psnr_p10_mean", False, "内容在变时显示画面 PSNR p10 均值 dB"),
    ("shown_psnr_p10_min", False, "内容在变时显示画面 PSNR p10 最差阶段 dB"),
    ("blurry_ms", True, "内容在变时发糊合计 ms"),
    ("sharp_count", False, "停下后变清晰的阶段数"),
    ("sharp_fast_count", False, "停下后 0.5 秒内变清晰的阶段数"),
]


# 图像、延迟和网络门槛逐场逐种子比较。单独核对总流量和探测开销，墙钟时间只用于排查仿真运行速度。
LOWER = ("freezes max_wait_ms first_picture_ms skipped bad recoveries keyframes sent_bytes probe_bytes "
         "retransmitted net_lost net_queue_dropped rate_cuts rate_deep_cuts "
         "fps_changes seg_mean_queue_ms seg_max_queue_ms picture_latency_p50_ms "
         "picture_latency_p95_ms stalls blurry_ms").split()
HIGHER = ("rate_p50_kbps rate_p5_kbps rate_time_p50_kbps rate_time_p5_kbps "
          "frames shown_psnr_p10_min shown_psnr_p10_mean").split()
IDENTITY = ("name seed codec byte_model sim_s estimator byte_noise rng_layout "
            "source_hash base_one_way_ms").split()
# 历史 CSV 允许没有这些列。只要出现，就必须成对一致。
TAGS = "session target_fps sender_fps quality usage_mode first_flight".split()
COUNTS = ("frames keyframes freezes skipped bad recoveries retransmitted sent_bytes "
          "probe_bytes net_lost net_queue_dropped rate_cuts rate_deep_cuts fps_changes stalls").split()


def validate_evidence(row, where):
    for name in ["seed", "rng_layout", *COUNTS]:
        if not re.fullmatch(r"[0-9]{1,20}", row[name]) or int(row[name]) >= 1 << 64:
            raise ValueError(f"{where} 无效计数 {name}")
    for name in ("sim_s", "base_one_way_ms", "max_wait_ms", "rate_p50_kbps", "rate_p5_kbps",
                 "rate_time_p50_kbps", "rate_time_p5_kbps"):
        if metric(row[name]) is None:
            raise ValueError(f"{where} 缺少 {name}")
    validate_tags(row, where)
    # batch 每段同时给出均值与最大值。单独一个 "-" 表示该世界没有分段路径。
    mean, peak = row["seg_mean_queue_ms"], row["seg_max_queue_ms"]
    if (mean, peak) != ("-", "-"):
        if mean.count(";") != peak.count(";") or "-" in mean.split(";") + peak.split(";"):
            raise ValueError(f"{where} 缺少网络分段指标")


def validate_tags(row, where):
    if not all(row[c].strip() for c in IDENTITY):
        raise ValueError(f"{where} 缺少场景参数")
    for name in TAGS:
        if name not in row:
            continue
        value = row[name]
        if not value.strip():
            raise ValueError(f"{where} 缺少 {name}")
        if name == "target_fps" and value == "auto":
            continue
        if name in ("target_fps", "sender_fps") and not re.fullmatch(r"[1-9][0-9]*", value):
            raise ValueError(f"{where} 无效 {name}")


def check_columns(fields, path):
    required = set(LOWER + HIGHER + IDENTITY + ["error", "world_hash", "sharp_ms"])
    missing = required.difference(fields)
    if len(fields) != len(set(fields)):
        raise ValueError(f"{path} 重复列名")
    if missing:
        raise ValueError(f"{path} 缺列 {sorted(missing)}")


def load_strict(path):
    rows = {}
    with open(path, newline="", encoding="utf-8") as f:
        reader = csv.DictReader(f, strict=True)
        check_columns(reader.fieldnames or [], path)
        for row in reader:
            key = row["world_hash"]
            where = f"{path} 第 {reader.line_num} 行"
            if None in row.values() or None in row or not key.strip() or key in rows or row["error"]:
                raise ValueError(f"{where} 不完整、重复或运行失败")
            validate_evidence(row, where)
            rows[key] = row
    if not rows:
        raise ValueError(f"{path} 没有可比较的场景")
    return rows


def metric(value):
    if value == "-":
        return None
    # batch 只输出非负十进制数。Decimal 还会接受下划线和负数。
    if not re.fullmatch(r"[0-9]+(?:\.[0-9]+)?", value):
        raise ValueError(f"无效指标 {value!r}")
    return Decimal(value)


def worse(old, new, lower):
    a, b = metric(old), metric(new)
    if a is None:
        return False
    if b is None:
        return True
    return b > a if lower else b < a


def regressions(before, after):
    if before.keys() != after.keys():
        raise ValueError(f"两边场景不一致，差 {len(before.keys() ^ after.keys())} 场")
    for key, a in before.items():
        b = after[key]
        for column in IDENTITY + TAGS:
            if a.get(column) != b.get(column):
                raise ValueError(f"{key} 的场景参数 {column} 不一致")
        if (a["seg_mean_queue_ms"] == "-") != (b["seg_mean_queue_ms"] == "-"):
            raise ValueError(f"{key} 的分段路径不一致")
        case = f"{a['name']} seed={a['seed']}"
        # 长度必须一致。逐段对比，不能用另一段更快抵消本段变慢或未恢复。
        for name in LOWER + HIGHER + ["sharp_ms"]:
            lower = name not in HIGHER
            if name in ("sharp_ms", "seg_mean_queue_ms", "seg_max_queue_ms"):
                left, right = a[name].split(";"), b[name].split(";")
                if len(left) != len(right):
                    raise ValueError(f"{case} {name} 的阶段数不一致")
                for i, (x, y) in enumerate(zip(left, right)):
                    if worse(x, y, lower):
                        yield f"{case} {name}[{i}] {x} → {y}"
            elif worse(a[name], b[name], lower):
                yield f"{case} {name} {a[name]} → {b[name]}"


def check_strict(old_path, new_path):
    try:
        before, after = load_strict(old_path), load_strict(new_path)
        failed = list(regressions(before, after))
    except (ValueError, OSError, csv.Error) as exc:
        sys.exit(str(exc))
    if failed:
        print(*failed, sep="\n", file=sys.stderr)
        sys.exit(f"{len(failed)} 项退化，拒绝通过")
    print(f"{len(before)} 场逐项零退化")


def num(row, col):
    if col in ("sharp_count", "sharp_fast_count"):
        parts = [float(p) for p in row.get("sharp_ms", "").split(";") if p not in ("", "-")]
        return float(len(parts) if col == "sharp_count" else sum(1 for p in parts if p <= 500))
    v = row.get(col, "")
    return float(v) if v not in ("", "-") else float("nan")


def load(path):
    with open(path, encoding="utf-8") as f:
        return {r["world_hash"]: r for r in csv.DictReader(f) if not r.get("error")}


def stats(diffs):
    n = len(diffs)
    if n == 0:
        return float("nan"), float("nan")
    mean = sum(diffs) / n
    if n < 2:
        return mean, float("nan")
    var = sum((d - mean) ** 2 for d in diffs) / (n - 1)
    return mean, 2 * math.sqrt(var / n)


def report(pairs, title):
    print(f"\n## {title}（{len(pairs)} 对）\n")
    print("| 量 | 改前均值 | 改后均值 | 差（改后−改前）± 2 标准误 | 有差别 | 改后更好 / 更差 / 一样 |")
    print("|---|---|---|---|---|---|")
    for col, smaller_better, label in METRICS:
        a = [num(x, col) for x, _ in pairs]
        b = [num(y, col) for _, y in pairs]
        ok = [(p, q) for p, q in zip(a, b) if not (math.isnan(p) or math.isnan(q))]
        if not ok:
            continue
        d = [q - p for p, q in ok]
        mean, se2 = stats(d)
        sig = "是" if not math.isnan(se2) and abs(mean) > se2 else "否"
        if smaller_better is None:
            better = worse = "-"
            same = sum(1 for x in d if x == 0)
        else:
            better = sum(1 for x in d if (x < 0 if smaller_better else x > 0))
            worse = sum(1 for x in d if (x > 0 if smaller_better else x < 0))
            same = len(d) - better - worse
        ma = sum(p for p, _ in ok) / len(ok)
        mb = sum(q for _, q in ok) / len(ok)
        print(f"| {label} | {ma:.1f} | {mb:.1f} | {mean:+.1f} ± {se2:.1f} | {sig} | {better} / {worse} / {same} |")


def main():
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("baseline")
    parser.add_argument("candidate")
    parser.add_argument("--strict", action="store_true")
    parser.add_argument("--by-name", action="store_true")
    args = parser.parse_args()
    if args.strict:
        return check_strict(args.baseline, args.candidate)
    before, after = load(args.baseline), load(args.candidate)
    keys = sorted(set(before) & set(after))
    missing = (set(before) ^ set(after))
    if missing:
        print(f"注意：{len(missing)} 个世界只在一边有，没有配对", file=sys.stderr)
    pairs = [(before[k], after[k]) for k in keys]
    report(pairs, "全部")
    if args.by_name:
        names = sorted({p[0]["name"] for p in pairs})
        print("\n## 按场景名\n")
        print("| 场景 | 对数 | 冻结 改前→改后 | 最长等待中位 改前→改后 | 码率 5% 分位均值 改前→改后 | 降幅过半 改前→改后 |")
        print("|---|---|---|---|---|---|")
        for n in names:
            g = [p for p in pairs if p[0]["name"] == n]
            def tot(col, side):
                return sum(num(p[side], col) for p in g)
            def med(col, side):
                v = sorted(num(p[side], col) for p in g)
                return v[len(v) // 2]
            print(f"| {n} | {len(g)} | {tot('freezes',0):.0f} → {tot('freezes',1):.0f} | "
                  f"{med('max_wait_ms',0):.0f} → {med('max_wait_ms',1):.0f} | "
                  f"{tot('rate_time_p5_kbps',0)/len(g):.0f} → {tot('rate_time_p5_kbps',1)/len(g):.0f} | "
                  f"{tot('rate_deep_cuts',0):.0f} → {tot('rate_deep_cuts',1):.0f} |")


if __name__ == "__main__":
    main()
