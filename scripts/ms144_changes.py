"""按世界和指标拆分冻结退步的去向。保留原严格比较，不作总分。"""
import argparse
import csv
from pathlib import Path
import runpy
import sys

ROOT = Path(__file__).resolve().parents[1]
BENCH = ROOT / "crates/e2e/bench"
FROZEN = BENCH / "ms144/baseline.csv"
V1 = BENCH / "mmsys-startup/observations/replay-4fc78650/ms144.csv"
COMPARE = runpy.run_path(str(ROOT / "scripts/paired-compare.py"))


def losses(key, before, after):
    lines = COMPARE["regressions"]({key: before}, {key: after})
    # 只读取原比较器给出的项名与段号。若输出格式变化，拒绝产生不完整的汇总。
    items = set()
    case = f"{before['name']} seed={before['seed']}"
    for line in lines:
        label, field, _, arrow, _ = line.rsplit(maxsplit=4)
        if label != case or arrow != "→" or field in items or field.partition("[")[0] not in before:
            raise ValueError(f"{key} 无法唯一识别退步项 {line}")
        items.add(field)
    return items


def changes(frozen, primary, trial):
    if frozen.keys() != primary.keys() or frozen.keys() != trial.keys():
        raise ValueError("世界集合不一致")
    for key in sorted(frozen):
        a, b, c = frozen[key], primary[key], trial[key]
        original = losses(key, a, b)
        current = losses(key, a, c)
        yield dict(world_hash=key, name=a["name"], seed=a["seed"],
                   restored=columns(original - current),
                   introduced=columns(current - original),
                   remaining=columns(original & current),
                   v1=columns(losses(key, b, c)))


def columns(items):
    return " ".join(sorted(items))


def summary(label, rows):
    def count(column):
        return sum(len(row[column].split()) for row in rows)

    complete = sum(bool(row["restored"]) and not row["remaining"]
                   and not row["introduced"] and not row["v1"] for row in rows)
    clear = sum(not (row["remaining"] or row["introduced"] or row["v1"]) for row in rows)
    return dict(candidate=label, worlds=len(rows), restored=count("restored"),
                introduced=count("introduced"), remaining=count("remaining"),
                frozen=count("introduced") + count("remaining"), v1=count("v1"),
                clear=clear, recovered_worlds=complete)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("candidate", nargs="+", type=Path)
    parser.add_argument("--details", action="store_true", help="列出世界和具体指标")
    args = parser.parse_args()
    load = COMPARE["load_strict"]
    frozen, primary = load(FROZEN), load(V1)
    result = []
    for path in args.candidate:
        rows = list(changes(frozen, primary, load(path)))
        if args.details:
            result.extend(dict(candidate=path.stem, **row) for row in rows)
        else:
            result.append(summary(path.stem, rows))
    writer = csv.DictWriter(sys.stdout, fieldnames=result[0], lineterminator="\n")
    writer.writeheader()
    writer.writerows(result)


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError) as exc:
        sys.exit(str(exc))
