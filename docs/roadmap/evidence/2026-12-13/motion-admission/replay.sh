#!/usr/bin/env bash
# 在仓库根执行。依次给出旧例子、新例子、新输出目录。只复制合成输入。
set -euo pipefail
export LC_ALL=C
old=$1
now=$2
out=$3
mkdir "$out"
mkdir "$out"/{old,now,plain}
python3 -IB scripts/mmsys_worlds.py --out "$out/worlds" --workload motion \
    --pressure-mbps 1,300 --fps 240,360 --seconds 4 --sizes 1280x720 \
    --encode-us 0,7000 --max-bps 1000000,30000000
python3 -IB scripts/mmsys_worlds.py --out "$out/paired" --workload motion \
    --pressure-mbps 300,1 --fps 360 --seconds 12 --sizes 320x240 --encode-us 0,14000
for world in "$out"/worlds/*-360fps-*-enc0-max*.world; do
    grep -qx 'start_probe 1' "$world"
    sed 's/^start_probe 1$/start_probe 0/' "$world" > "$out/plain/${world##*/}"
done

pair() {
    local name=$1 cap=$2 world=$3
    test "$#" -eq 3
    "$old" "$world" "$cap" uniform "$out/old/$name" > "$out/old/$name.csv"
    "$now" "$world" "$cap" uniform "$out/now/$name" --departures > "$out/now/$name.csv"
}

play() {
    local src=$1 cpu=$2 link=$3 max=$4 cap=$5
    pair "src$src-enc$cpu-link$link-max$max-t$cap" "$cap" \
        "$out"/worlds/*-"$link"m-*-"$src"fps-*-enc"$cpu"-max"$max"000000-*.world
}

play 360 0 300 1 360
play 360 0 1 1 360
play 360 0 1 30 360
play 360 0 300 30 360
play 360 7000 300 1 360
play 360 7000 300 30 360
play 240 0 300 30 240
play 240 7000 300 30 240
play 360 0 300 30 240
play 240 0 300 30 360
for world in "$out"/{plain,paired}/*.world; do
    tag=${world#"$out"/}
    pair "${tag/\//-}" 360 "$world"
done
bash "$(dirname "$0")/check.sh" "$out/old" "$out/now" "$out/tables"
for table in wire gates phases summary groups pairs; do
    cmp "$(dirname "$0")/$table.csv" "$out/tables/$table.csv"
done
