"""只读复核同一批世界对冻结表的原有、消除、新增与仍未达标项。"""
import argparse
import sys
from collections import Counter
from dataclasses import dataclass
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
from gate import control, frozen, load, lost


@dataclass(frozen=True)
class Progress:
    worlds: int
    before: set
    after: set
    gains: set
    losses: set

    @property
    def removed(self):
        return self.before - self.after

    @property
    def added(self):
        return self.after - self.before

    @property
    def closer(self):
        return self.after & self.gains


def compare(rows):
    if not rows or not rows.keys() <= control.keys():
        raise ValueError("缺少世界或世界不在对照内")
    old = {k: control[k] for k in rows}
    base = {k: frozen[k] for k in rows}
    return Progress(len(rows), set(lost(base, old)), set(lost(base, rows)),
                    set(lost(rows, old)), set(lost(old, rows)))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("table", type=Path)
    args = parser.parse_args()
    try:
        rows = load(args.table)
        p = compare(rows)
    except (OSError, ValueError) as error:
        parser.error(str(error))
    print(f"本表 {p.worlds}/{len(control)} 场，未测 {len(control) - p.worlds} 场不计入统计")
    print(f"对冻结原有 {len(p.before)}，消除 {len(p.removed)}，新增 {len(p.added)}，"
          f"本表仍退 {len(p.after)} 项，涉及 {len({k for k, _ in p.after})} 场")
    print(f"对横带改善 {len(p.gains)}，退步 {len(p.losses)}，"
          f"改善但仍未达冻结线 {len(p.closer)}")
    for label, items in (("消除", p.removed), ("新增", p.added), ("接近", p.closer)):
        for key, name in sorted(items):
            row = rows[key]
            print(label, row["name"], row["seed"], key, name)
    counts = Counter(rows[k]["name"] for k, _ in p.after)
    for line, count in counts.most_common():
        print(line, "仍退", count)


if __name__ == "__main__":
    main()
