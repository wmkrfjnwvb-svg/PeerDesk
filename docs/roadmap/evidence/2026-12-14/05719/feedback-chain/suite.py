"""核对默认构建、旧证明、横带证明，分别使用同一份严格比较器。"""

import csv
import runpy
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
band = runpy.run_path(str(HERE / "band/check.py"))
verify = band["checks"]
load = verify["load"]
lost = verify["lost"]
require = verify["require"]
equal = verify["equivalent"]


def defaults(current, earlier, v1):
    equal(earlier, current)
    require(v1.keys() == current.keys(), "默认构建世界不全")
    changed = {}
    for key, row in current.items():
        old = v1[key]
        require(old.keys() == row.keys(), "默认构建列不匹配")
        fields = {k for k in old if old[k] != row[k]} - {"wall_ms"}
        if fields:
            require(fields == {"fingerprint"}, "默认构建产生指纹以外的变化")
            changed[key] = row
    require(len(changed) == 54, "指纹差异集合变化")
    equal(changed, load(HERE / "default-before-54.csv"))
    print("54 场指纹与拆分前一致，默认构建对 v1 严格指标相同")


def metric_value(row, field):
    label, sep, index = field.partition("[")
    if not sep:
        return row[label]
    return row[label].split(";")[int(index.removesuffix("]"))]


def remaining(frozen, v1, reference, trial):
    # 沿用最初 78 场的成员标记，保留阶段号。用全表差集另行检查是否有新失败。
    failures = lost(frozen, trial)
    history = verify["rows"]("../seed-audit/history.csv")
    original = {(r["world_hash"], r["metric"]) for r in history}
    require(
        original == lost(frozen, v1) and len(original) == len(history),
        "v1 逐项基准不符",
    )
    require(failures <= original, "出现新增冻结失败")
    for entry in history:
        key, field = entry["world_hash"], entry["metric"]
        if (key, field) in failures:
            yield {
                k: entry[k]
                for k in ("name", "seed", "world_hash", "in_first_78", "metric")
            } | {
                label: metric_value(table[key], field)
                for label, table in (
                    ("frozen", frozen),
                    ("v1", v1),
                    ("control", reference),
                    ("trial", trial),
                )
            }


def main():
    original = band["v1"]
    frozen = band["frozen"]
    normal = load(HERE / "default-144.csv")

    reference = load(HERE / "reference-144.csv")
    equal(band["base"], reference)
    equal(reference, load(HERE / "planned-144.csv"))
    trial = load(HERE / "band/trial-144.csv")
    data = list(remaining(frozen, original, reference, trial))
    if sys.argv[1:] == ["--remaining"]:
        writer = csv.DictWriter(
            sys.stdout, fieldnames=data[0].keys(), lineterminator="\n"
        )
        writer.writeheader()
        writer.writerows(data)
        return
    require(data == verify["rows"]("remaining.csv"), "冻结清单已变更")
    defaults(normal, load(HERE / "default-planned-144.csv"), original)
    print("早期 78 场剩余", sum(int(r["in_first_78"]) for r in data))
    for label, table in (
        ("默认", normal),
        ("双开关", reference),
        ("双开关与横带", trial),
    ):
        bad = lost(frozen, table)
        print(
            label,
            "v1 退步/改善",
            len(lost(original, table)),
            len(lost(table, original)),
            "冻结退步",
            len(bad),
            "世界数",
            len({key for key, _ in bad}),
        )
    fixed = lost(frozen, reference) - lost(frozen, trial)
    require(
        fixed
        == {
            ("298691bd30322397", metric)
            for metric in ("shown_psnr_p10_mean", "blurry_ms")
        },
        "消除的冻结差距有变化",
    )
    band["audit"](reference, trial)


if __name__ == "__main__":
    main()
