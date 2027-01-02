#!/usr/bin/env python3
"""生成 crates/e2e/traces/SPLIT.csv（开发集 / 验证集划分，规则见同目录 SPLIT.md）。

只看轨迹的名字、分组键和“以前有没有被用过”，不读任何回放结果。划分提交以后不改：
`--check` 重新生成并和仓库里的比较。用法：python3 -I scripts/make_split.py [--check]
"""
import argparse
import csv
import gzip
import io
from pathlib import Path
import sys

TRACES = Path(__file__).resolve().parents[1] / "crates/e2e/traces"
GATE = "02560 02605 02626 02651 02683 02703 05719 05729 09217 09235 09261 09401".split()
GATE4 = {"02560", "09235", "02530"}  # 另外被自动测试跑过的完整轨迹
# 自动测试实际回放过的（docs/research/sim-data-inventory.md）
E2E_USED = {"ucc4g-car-1", "ucc4g-car-3", "ucc4g-train-2", "ucc4g-train-4", "lumos5g-driving-1",
            "5gophers-walking", "starlink-2025-04-11-15-16-16"}
# 同一次测量的分组键。UCC：同一场景里文件头记的开始日期相同（car-4/6 相差 10 秒，train-4/6 相差 2 秒）；
# 没记日期的各自一组。Lumos5G：连续的测量编号（40/41、92/93、12/13）。5Gophers：三家运营商同车同时测。
SESSION = {"ucc4g-car-3": "0117", "ucc4g-car-8": "0117", "ucc4g-car-4": "0118", "ucc4g-car-6": "0118",
           "ucc4g-bus-4": "0127", "ucc4g-bus-5": "0127", "ucc4g-train-4": "0205", "ucc4g-train-6": "0205",
           "ucc4g-train-7": "1218", "ucc4g-train-8": "1218",
           "lumos5g-walking-1": "run7", "lumos5g-walking-2": "run12-13", "lumos5g-walking-3": "run12-13",
           "lumos5g-walking-4": "run26", "lumos5g-driving-1": "run40-41", "lumos5g-driving-2": "run40-41",
           "lumos5g-driving-3": "run92-93", "lumos5g-driving-4": "run92-93"}
SESSION.update({f"5gophers-driving-{n}-{c}": f"drive{n}" for n in (1, 2)
                for c in ("sprint", "tmobile", "verizon")})


def pick(groups):
    """没用过的组按组内第一个名字排序，取第 2、5、8…… 组进验证集；只有一组时就取它。"""
    order = sorted(groups, key=lambda g: min(g))
    chosen = order[1::3] if len(order) > 1 else order
    return {name for g in chosen for name in g}


def small(dataset, names, stratum_of, used):
    """按场景分层，整组划分。组里有一条用过，整组进开发集。"""
    strata = {}
    for n in sorted(names):
        strata.setdefault(stratum_of(n), {}).setdefault(SESSION.get(n, n), []).append(n)
    for stratum, sessions in strata.items():
        tainted = [g for g in sessions.values() if used & set(g)]
        fresh = [g for g in sessions.values() if not used & set(g)]
        val = pick(fresh)
        for g in tainted + fresh:
            for n in g:
                if n in val:
                    yield dataset, n, "validation", stratum, "没被自动测试用过；按固定规则抽中"
                elif used & set(g):
                    why = "自动测试回放过" if n in used else "和自动测试用过的轨迹同一次测量"
                    yield dataset, n, "dev", stratum, why
                else:
                    yield dataset, n, "dev", stratum, "没被自动测试用过；固定规则未抽中"


def table(path):
    with (gzip.open if path.suffix == ".gz" else open)(path, "rt", encoding="utf-8", newline="") as f:
        yield from csv.DictReader(f)


def stems(folder, pattern="*.csv"):
    return [p.stem for p in (TRACES / folder).glob(pattern)]


def rows():
    # 门禁的 12 条是同名完整通话的 40 秒窗口，同一通话留在开发集
    for i in GATE:
        yield "ms-gate", "ms-" + i, "dev", "gate", "144 场和门禁在用，调过几周"
    used = {"ms-" + i for i in set(GATE) | GATE4}
    yield from small("ms-full", stems("ms-full"), lambda n: "never-gated", used)
    yield from small("ucc-4g", stems("ucc-4g"), lambda n: n.split("-")[1], E2E_USED)
    yield from small("lumos5g", stems("lumos5g"), lambda n: n.split("-")[1], E2E_USED)
    yield from small("5gophers", stems("5gophers", "5gophers-[dw]*.csv"),
                     lambda n: "walking" if n.endswith("walking") else "driving", E2E_USED)
    for n in stems("5gophers", "*ping*.csv"):
        yield "5gophers-ping", n, "dev", "ping", "延迟样本按种子轮流给所有 5G 成员用，没法分开"
    yield from small("starlink", [n[:-3] for n in stems("starlink", "*-dl.csv")],
                     lambda n: "day", E2E_USED)
    for r in table(TRACES / "mmsys24/cases.csv"):
        yield "mmsys-default75", r["case"], "dev", f"{r['kind']}/{r['band']}", "默认 130 场在用"
    for r in table(TRACES / "mmsys24/start400.csv"):
        yield "mmsys-start400", r["case"], "dev", f"{r['call_kind']}/{r['band']}", "启动摸排用过"
    for r in table(TRACES / "mmsys24/dev/cases.csv.gz"):
        yield "mmsys-dev", r["case"], "dev", f"{r['kind']}/{r['band']}", "开发包（含 2026-12-16 摸排的 4,016 种输入）"
    for r in table(TRACES / "mmsys24/holdout/cases.csv.gz"):
        yield "mmsys-holdout", r["case"], "validation", f"{r['kind']}/{r['band']}", "留出分区，以前不在仓库里"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    out = io.StringIO()
    w = csv.writer(out, lineterminator="\n")
    w.writerow("dataset id split stratum reason".split())
    w.writerows(rows())
    target = TRACES / "SPLIT.csv"
    if args.check:
        sys.exit(0 if target.read_text(encoding="utf-8") == out.getvalue() else "SPLIT.csv 和规则不一致")
    target.write_text(out.getvalue(), encoding="utf-8")


if __name__ == "__main__":
    main()
