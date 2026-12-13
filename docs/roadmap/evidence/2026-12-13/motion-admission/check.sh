#!/usr/bin/env bash
# 在仓库根执行。每个发送会话只核一次，按原标签、模板指纹和目标档位核对。
set -euo pipefail
export LC_ALL=C
old=$1
now=$2
out=$3
test "$(find "$now" -maxdepth 1 -type f -name '*.csv' | wc -l)" -eq 18
test "$(find "$old" -maxdepth 1 -type f -name '*.csv' | wc -l)" -eq 18
for file in "$now"/*.csv; do
    name=$(basename "$file" .csv)
    cmp "$old/$name.csv" "$file"
    for table in captures limits frames samples; do
        cmp "$old/$name/$table.csv" "$now/$name/$table.csv"
    done
    # 真实墙钟受调度影响，只要求任务身份逐一相同。
    test -s "$now/$name/wall.csv" && test -s "$old/$name/wall.csv" || exit 1
    cut -d, -f1 "$old/$name/wall.csv" | cmp - <(cut -d, -f1 "$now/$name/wall.csv")
done
python3 -IB scripts/motion_admission.py --out "$out" "$now"/*.csv
awk 'FNR==1 && NR>1 {next} {print}' "$now"/*.csv > "$out/summary.csv"
python3 -IB scripts/pacing.py --groups "$now"/*/pacing.csv > "$out/groups.csv"
python3 -IB "$(dirname "$0")/pairs.py" "$now" "$out/pairs.csv"
