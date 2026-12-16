"""从仓库两次软件 H.264 回放归档复核固定及扩展对照。不运行仿真。"""

import csv
import gzip
from pathlib import Path
import runpy
from tempfile import TemporaryDirectory

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[4]
SURVEY = ROOT / "docs/research/data/survey-2026-12-16"
COST = HERE.parents[1] / "2026-12-15/05729/cost/paired/results.csv"
RULE = runpy.run_path(str(ROOT / "scripts/paired-compare.py"))
LANES = {"rdp": 3, "office": 20, "fps": 35, "matrix": 104, "start400": 400,
         "extra": 3616, "ext": 661, "by-sa": 1}


def load(path):
    if path.suffix != ".gz":
        return RULE["load_strict"](path)
    with TemporaryDirectory() as tmp:
        table = Path(tmp) / "unpacked.csv"
        with gzip.open(path, "rb") as f:
            table.write_bytes(f.read())
        return RULE["load_strict"](table)


def compare(label, old, new, count):
    if len(new) != count:
        raise ValueError(f"{label} 缺场或多场")
    lost = list(RULE["regressions"](old, new))
    gained = list(RULE["regressions"](new, old))
    changed = [key for key in old if old[key]["fingerprint"] != new[key]["fingerprint"]]
    print(f"{label} 共 {count} 场，{len(gained)} 进，{len(lost)} 退，指纹变化 {len(changed)} 场")
    if lost:
        raise ValueError(lost)
    for key in old:
        a, b = old[key], new[key]
        if a.keys() != b.keys():
            raise ValueError(f"{label} 字段不同")
        differences = [k for k in a if k != "wall_ms" and a[k] != b[k]]
        if differences:
            print(key, a["name"], " ".join(f"{k}={a[k]}→{b[k]}" for k in differences))


def retries(rows, revision):
    with (HERE / "rdp/retries.csv").open(encoding="utf-8", newline="") as f:
        packets = [p for p in csv.DictReader(f) if p["revision"] == revision]
    for key, case in rows.items():
        sent = [p for p in packets if p["world_hash"] == key]
        if len({p["seq"] for p in sent}) != len(sent) or len(sent) != int(case["retransmitted"]):
            raise ValueError(f"{key} 重传数不符")
        late = sum(int(p["retry_arrived_us"]) > int(p["shown_us"]) for p in sent)
        early = sum(int(p["original_arrived_us"]) < int(p["at_us"]) for p in sent)
        size = sum(int(p["wire_bytes"]) for p in sent)
        print(revision, key, f"发出 {len(sent)} 片 {size} B，原片已到 {early}，显示后才到 {late}")


def main():
    compare("ms144", load(COST), load(HERE / "ms144.csv"), 144)
    default = HERE / "default"
    compare("默认 ms144", load(default / "ms144-before.csv"), load(default / "ms144.csv"), 144)
    seen = set()
    for name, count in LANES.items():
        old, new = (load(folder / name / "results.csv.gz") for folder in (SURVEY, HERE))
        if seen.intersection(new):
            raise ValueError(f"{name} 与前组世界重复")
        compare(name, old, new, count)
        seen.update(new)
        if name == "rdp":
            retries(old, "before")
            retries(new, "after")
    print(f"扩展组共 {len(seen)} 个不同输入。以上进退计数沿用严格脚本，其他列只列差异。")


if __name__ == "__main__":
    main()
