#!/bin/bash
# 真实轨迹几套测量的运行器（只本地跑）。汇总用 scripts/real_traces.py。
#
# 用法：scripts/real-traces-run.sh <套件> <版本标签> <已构建的仓库根目录> <输出根目录>
#   套件：population | start400 | mmsys130 | sample-dev | sample-holdout | population-val
#   先在那个根目录里 cargo build --release --locked -p peerdesk-e2e --example batch --example population --example desktop_metrics
#   （144 场用那个版本自带的 scripts/bench-ms144.sh）。
#   场景文件用本脚本所在仓库的生成器和划分清单生成，两个版本用同一套；结果在 <输出根目录>/<套件>/<版本标签>/。
#   mmsys130 第二个版本跑时，设 AGAINST=<第一个版本的结果目录> 做严格比较。
set -euo pipefail
suite=$1 rev=$2 root=$(cd "$3" && pwd) base=$(mkdir -p "$4" && cd "$4" && pwd)
here=$(cd "$(dirname "$0")/.." && pwd)
bin=$root/target/release/examples
out=$base/$suite/$rev
worlds=$base/$suite/worlds
mkdir -p "$base/$suite"
[ -e "$out" ] && { echo "$out 已存在" >&2; exit 2; }
mkdir -p "$out"
start=$(date +%s)
run_batch() { "$bin/batch" --jobs "${JOBS:-4}" --out "$out/$2.csv" "$1" || echo "batch 有会话出错（见 error 列）"; }

case $suite in
population | population-val)
    want=dev
    [ "$suite" = population-val ] && want=validation
    # 清单只能按类选成员，所以全生成后按划分清单挑
    printf 'member %s\n' "ms seeds=1" "ucc seeds=2" "starlink seeds=4" "lumos5g seeds=2" "5gophers seeds=2" >"$base/$suite/manifest.txt"
    mkdir -p "$worlds-$rev" "$out/worlds"
    "$bin/population" --manifest "$base/$suite/manifest.txt" --out "$worlds-$rev" >/dev/null
    python3 -I - "$here/crates/e2e/traces/SPLIT.csv" "$want" "$worlds-$rev" "$out/worlds" <<'PY'
import csv, pathlib, shutil, sys
split, want, src, dst = sys.argv[1:]
sets = {"ms-full", "ucc-4g", "lumos5g", "5gophers", "starlink"}
keep = {r["id"] for r in csv.DictReader(open(split, encoding="utf-8")) if r["dataset"] in sets and r["split"] == want}
n = 0
for r in csv.DictReader(open(pathlib.Path(src) / "index.csv", encoding="utf-8")):
    if r["cell"] in keep:
        name = r["world_hash"] + ".world"
        shutil.copy(pathlib.Path(src) / name, pathlib.Path(dst) / name)
        n += 1
print(f"{want}: {len(keep)} 条轨迹，{n} 场")
PY
    run_batch "$out/worlds" now
    ;;
start400)
    [ -d "$worlds" ] || python3 -I "$here/scripts/mmsys_start400.py" "$worlds" >/dev/null
    run_batch "$worlds" now
    ;;
mmsys130)
    rmdir "$out"
    python3 -I "$here/scripts/mmsys_suite.py" "$out" --metrics "$bin/desktop_metrics" \
        ${AGAINST:+--against "$AGAINST"} 2>&1 | tee "$base/$suite/$rev.log" || echo "套件比较退出码非 0（见日志）"
    ;;
sample-dev | sample-holdout)
    split=${suite#sample-}
    catalog=$here/crates/e2e/traces/mmsys24/$split
    if [ ! -d "$worlds-startup" ]; then
        ids=$(python3 -I "$here/scripts/real_traces.py" sample "$split" 300)
        python3 -I "$here/scripts/mmsys_worlds.py" --catalog "$catalog" --out "$worlds-startup" --cases "$ids" \
            --workload startup --rtt-ms 180 --sizes 1440x900 --seconds 10 --fps 30 --encode-us 150000 >/dev/null
        python3 -I "$here/scripts/mmsys_worlds.py" --catalog "$catalog" --out "$worlds-office" --cases "$ids" \
            --workload office --rtt-ms 50 --seconds 16 --fps 30 >/dev/null
    fi
    run_batch "$worlds-startup" startup
    run_batch "$worlds-office" office
    ;;
*)
    echo "不认识的套件 $suite" >&2
    exit 2
    ;;
esac
echo "$suite $rev $(($(date +%s) - start)) 秒" | tee -a "$base/times.txt"
