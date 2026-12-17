"""复查固定微软 144 场的三份对照。只放过主机墙钟差异。"""
from pathlib import Path
import runpy

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[4]
BENCH = ROOT / "crates/e2e/bench/ms144"
HISTORY = HERE.parents[1]
PAIRED = HISTORY / "2026-12-15/05729/cost/paired"
RULES = runpy.run_path(str(ROOT / "scripts/paired-compare.py"))
load = RULES["load_strict"]
regressions = RULES["regressions"]


def require(ok, message):
    if not ok:
        raise ValueError(message)


def compare(name, path, current, *, exact):
    baseline = load(path)
    worse = list(regressions(baseline, current))
    better = list(regressions(current, baseline))
    cases = sum(any(regressions({k: baseline[k]}, {k: row})) for k, row in current.items())
    different = {k for k in current if current[k]["fingerprint"] != baseline[k]["fingerprint"]}
    print(f"{name}   {len(better)} 进 {len(worse)} 退，退步场次 {cases}，指纹差异 {len(different)}")
    if exact:
        for world, row in current.items():
            old = baseline[world]
            fields = row.keys() | old.keys()
            changed = {k for k in fields if row.get(k) != old.get(k)} - {"wall_ms"}
            require(not changed, f"{name} {world} 有变化 {sorted(changed)}")
    else:
        require((cases, len(worse)) == (108, 768), "历史差距已变化，请重新评估")


def main():
    current = load(HERE / "now.csv")
    worlds = {p.stem for p in (BENCH / "worlds").glob("*.world")}
    require(current.keys() == worlds and len(worlds) == 144, "世界集合不一致")
    require((HERE / "options").read_bytes() == (PAIRED / "options").read_bytes(), "功能配置不一致")
    compare("12 月 15 日开发配置", PAIRED / "results.csv", current, exact=True)
    compare("12 月 16 日开发配置", HISTORY / "2026-12-16/adaptive/ms144.csv", current, exact=True)
    compare("早期冻结表", BENCH / "baseline.csv", current, exact=False)


if __name__ == "__main__":
    main()
