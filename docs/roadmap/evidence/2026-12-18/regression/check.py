"""按场景 ID 复查三个版本的结果、逐帧记录摘要和早期冻结差距。"""
import csv
import gzip
from pathlib import Path
import re
import runpy
import tempfile
import sys

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[4]
HISTORY = HERE.parents[1]
RULES = runpy.run_path(str(ROOT / "scripts/paired-compare.py"))
VERSIONS = ("31ca19ee", "9e2ad498", "76038311")



def require(ok, message):
    if not ok:
        raise ValueError(message)


def load(path):
    with tempfile.TemporaryDirectory() as tmp:
        table = Path(tmp) / "results.csv"
        table.write_bytes(gzip.decompress(path.read_bytes()))
        return RULES["load_strict"](table)


def compare(a, b, name):
    require(set(a) == set(b), f"{name} 的场景集合有差异")
    require(not any(RULES["regressions"](a, b)), f"{name} 有退步")
    for key, row in a.items():
        other = b[key]
        changes = {k for k in set(row) | set(other) if row.get(k) != other.get(k)} - {"wall_ms"}
        require(not changes, f"{name} {key} 的字段有变化 {sorted(changes)}")


def verify(lane, count):
    folder = HERE / lane
    source = HISTORY / "2026-12-16/adaptive" / lane / "results.csv.gz"
    if lane == "ms":
        expected = {p.stem for p in (ROOT / "crates/e2e/bench/ms144/worlds").glob("*.world")}
    else:
        with gzip.open(source, "rt") as f:
            expected = {r["world_hash"] for r in csv.DictReader(f)}
    tables = [load(folder / f"{version}.csv.gz") for version in VERSIONS]
    require(len(expected) == count and tables[-1].keys() == expected, f"{lane} 输入不匹配")
    for version, table in zip(VERSIONS[:-1], tables[:-1]):
        compare(table, tables[-1], f"{lane}/{version}")
    with gzip.open(folder / "frames.sha256.csv.gz", "rt") as f:
        hashes = list(csv.DictReader(f))
    require(len(hashes) == count and {r["world_hash"] for r in hashes} == expected,
            f"{lane} 帧表清单不匹配")
    for row in hashes:
        digests = {row[key] for key in VERSIONS}
        require(len(digests) == 1 and re.fullmatch("[0-9a-f]{64}", digests.pop()),
                f"{lane} {row['world_hash']} 帧表摘要有变化")
    print(f"{lane}  {count} 场，结果与逐帧摘要相同")
    return tables[-1]


def main():
    current = verify("ms", 144)
    compare(RULES["load_strict"](HISTORY / "2026-12-17/ms144/now.csv"), current, "12 月 17 日开发配置")
    base = RULES["load_strict"](ROOT / "crates/e2e/bench/ms144/baseline.csv")
    worse = list(RULES["regressions"](base, current))
    better = list(RULES["regressions"](current, base))
    affected = sum(any(RULES["regressions"]({k: base[k]}, {k: v})) for k, v in current.items())
    print(f"早期冻结表  {len(better)} 进，{len(worse)} 退，涉及 {affected} 场退步")
    require((len(worse), affected) == (768, 108), "历史差距发生变化，请单独复核")
    require(sys.argv[1:] in ([], ["--fixed-only"]), "仅支持可选参数 --fixed-only")
    print("仅核对了固定组。")


if __name__ == "__main__":
    main()
