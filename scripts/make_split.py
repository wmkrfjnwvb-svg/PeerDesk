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


# 原 26 条 UCC 的测量日期（MMDD）。仓库文件里大多没记；2027-01-02 用原始 LTE_Dataset.zip（Zenodo 1219679，
# md5 27da16b90a94ded3511bad9682f2e166）跑 ucc4g-traces.py 的 rows() 逐字节对上原文件名得到。
UCC_DATE = dict(zip(
    [f"ucc4g-{m}-{i}" for m, n in (("bus", 6), ("car", 8), ("pedestrian", 2), ("static", 2), ("train", 8))
     for i in range(1, n + 1)],
    "0126 0125 1130 0127 0127 0125  0118 0118 0117 0118 1211 0118 1204 0117  1218 1217  1122 0127  "
    "1125 0205 1124 0205 0202 0205 1218 1218".split()))
# 加入新轨迹时发现和开发集同一次测量，从验证挪到开发（这些都没回放过；只许往这个方向挪）
MOVED = {"ucc4g-car-4": "和 car-1、car-2 同一天（01-18）", "ucc4g-car-6": "和 car-1、car-2 同一天（01-18）",
         "lumos5g-walking-2": "测量 12 和测量 7（walking-1，开发）在同一段连续编号里",
         "lumos5g-walking-3": "测量 13 和测量 7（walking-1，开发）在同一段连续编号里"}
OLD_RUNS = {"lumos5g-walking-1": 7, "lumos5g-walking-2": 12, "lumos5g-walking-3": 13, "lumos5g-walking-4": 26,
            "lumos5g-driving-1": 40, "lumos5g-driving-2": 41, "lumos5g-driving-3": 92, "lumos5g-driving-4": 93}


def thirds(keys):
    """排好序的组里取第 2、5、8……个（和原来的规则相同）。"""
    order = sorted(keys)
    return set(order[1::3] if len(order) > 1 else order)


def new_rows(old):
    """2027-01-02 加入的轨迹（NEW-2027-01-02.csv）。old 是旧轨迹的划分结果：id → dev / validation。"""
    new = list(table(TRACES / "NEW-2027-01-02.csv"))
    pristine = "新入库、从未回放；按固定规则抽中"

    def emit(rows, key_of, stratum_of, family_of, old_keys):
        """old_keys：组键 → 旧轨迹在这一组里的划分集合。"""
        fresh = {}
        for r in rows:
            if key_of(r) not in old_keys:
                fresh.setdefault(family_of(r), set()).add(key_of(r))
        val = set().union(*(thirds(v) for v in fresh.values())) if fresh else set()
        for r in rows:
            k = key_of(r)
            if k in old_keys:
                side = "dev" if "dev" in old_keys[k] else "validation"
                why = "和旧开发轨迹同一次测量" if side == "dev" else "和旧验证轨迹同一次测量"
            else:
                side = "validation" if k in val else "dev"
                why = pristine if side == "validation" else "新入库；固定规则未抽中"
            yield r["dataset"], r["trace"], side, stratum_of(r), why

    ucc = [r for r in new if r["dataset"] == "ucc-4g"]
    keys = {}
    for n, date in UCC_DATE.items():
        keys.setdefault((n.split("-")[1], date), set()).add(old[n])
    yield from emit(ucc, lambda r: (r["stratum"], r["trace"].split("-")[2][4:]), lambda r: r["stratum"],
                    lambda r: r["stratum"], keys)

    # Lumos5G：同一类别里测量编号连续的一段算一次测量活动
    lumos = [r for r in new if r["dataset"] == "lumos5g"]
    mode = {int(r["group"][3:]): r["stratum"] for r in lumos}
    mode.update({n: name.split("-")[1] for name, n in OLD_RUNS.items()})
    block, start, prev = {}, None, None
    for n in sorted(mode):
        if prev is None or n != prev + 1 or mode[n] != mode[prev]:
            start = n
        block[n], prev = start, n
    keys = {}
    for name, n in OLD_RUNS.items():
        keys.setdefault(block[n], set()).add(old[name])
    yield from emit(lumos, lambda r: block[int(r["group"][3:])], lambda r: r["stratum"], lambda r: r["stratum"], keys)

    # 5Gophers：按测试场次分组；朝向测试只有一个场次名，按角度分。族内抽三分之一
    def group(r):
        return r["condition"] if r["group"] == "orientation" else r["group"]

    for dataset in ("5gophers", "5gophers-ping"):
        yield from emit([r for r in new if r["dataset"] == dataset], group,
                        lambda r: r["condition"][:2] + "-static",
                        lambda r: r["group"].split("-")[0], {})


def table(path):
    with (gzip.open if path.suffix == ".gz" else open)(path, "rt", encoding="utf-8", newline="") as f:
        yield from csv.DictReader(f)


def stems(folder, pattern="*.csv"):
    return [p.stem for p in (TRACES / folder).glob(pattern)]


def rows():
    old = {}
    for dataset, n, side, stratum, why in old_rows():
        if n in MOVED:
            side, why = "dev", "2027-01-02 更正：" + MOVED[n]
        old[n] = side
        yield dataset, n, side, stratum, why
    yield from new_rows(old)


def old_rows():
    # 门禁的 12 条是同名完整通话的 40 秒窗口，同一通话留在开发集
    for i in GATE:
        yield "ms-gate", "ms-" + i, "dev", "gate", "144 场和门禁在用，调过几周"
    used = {"ms-" + i for i in set(GATE) | GATE4}
    yield from small("ms-full", stems("ms-full"), lambda n: "never-gated", used)
    yield from small("ucc-4g", [f"ucc4g-{m}-{i}" for m, n in (("bus", 6), ("car", 8), ("pedestrian", 2), ("static", 2), ("train", 8))
                               for i in range(1, n + 1)], lambda n: n.split("-")[1], E2E_USED)
    yield from small("lumos5g", list(OLD_RUNS), lambda n: n.split("-")[1], E2E_USED)
    yield from small("5gophers", ["5gophers-walking"] + [f"5gophers-driving-{n}-{c}" for n in (1, 2)
                                                          for c in ("sprint", "tmobile", "verizon")],
                     lambda n: "walking" if n.endswith("walking") else "driving", E2E_USED)
    for n in [f"5gophers-ping-5g-{i:02}" for i in range(1, 11)]:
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
