"""只比较确实已提交的相邻单步。中间至少有一次输入，不以未提交的报价推测结果。"""
import csv
import sys
from pathlib import Path
from statistics import mean

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
from progress import compare, load
from audit_admission import require


def main():
    rows = load(HERE / "period60-60.csv")
    p = compare(rows)
    require((p.worlds, len(p.gains), len(p.losses), len(p.before), len(p.after), len(p.added)) ==
            (60, 52, 0, 293, 287, 0), "门槛结果变化")
    seen = set()
    errors = []
    with (HERE / "estimates.csv").open(encoding="utf-8", newline="") as f:
        for r in csv.DictReader(f):
            world = rows[r["world"]]
            require((world["name"], world["seed"]) == (r["line"], r["seed"]), "世界不符")
            key = (r["world"], r["frame"])
            require(key not in seen and int(r["changes"]) > 0, "重复或没有跨输入")
            seen.add(key)
            raw, previous, actual = (int(r[k]) for k in ("raw", "previous_bytes", "actual"))
            middle = (raw + previous) // 2
            prior = middle if int(r["bytes"]) < previous else raw
            # spent 是累计消耗，单位为上次样本每字节的千分之一。
            current = middle if int(r["spent"]) < previous * 1000 else raw
            require((prior, current) == (int(r["by_bytes"]), int(r["by_area"])), "估算不符")
            errors.append((raw - actual, prior - actual, current - actual))
    changed = [e for e in errors if e[1] != e[2]]
    require((len(errors), len(changed)) == (66, 6), "样本数变化")
    for name, subset in (("全部", errors), ("区分有效期后估算不同", changed)):
        print(name, len(subset), "项")
        for label, values in zip(("原始", "累计字节", "采样比例"), zip(*subset)):
            print(label, "平均绝对误差 B", round(mean(map(abs, values)), 2),
                  "低估", sum(v < 0 for v in values))


if __name__ == "__main__":
    main()
