#!/usr/bin/env bash
# 对语料里的每个场景跑 0a（静止场景）和 0c/0d/0e（其余场景）。
# 终端场景另跑一遍“按字符格切开连通块”的变体（out/cell_*.csv），用来核实字形块命中率低的原因。
# 字符格的列宽和相位是从采集帧的墨迹列直方图量出来的（1 倍 9 像素，2 倍 18 像素）。
set -u
cd "$(dirname "$0")"
B=target/release/folio-stage0
mkdir -p out
for f in corpus/static_*.mkv; do
  n=$(basename "$f" .mkv)
  echo "$n $(ffmpeg -loglevel error -i "$f" -f rawvideo -pix_fmt bgr0 - | $B static 1920 1080)"
done | tee out/static.txt
one() { ffmpeg -loglevel error -i corpus/$1.mkv -f rawvideo -pix_fmt bgr0 - | $B analyze 1920 1080 out/$2.csv && echo "done $2"; }
for f in corpus/*.mkv; do
  n=$(basename "$f" .mkv)
  case $n in static_*) continue ;; esac
  # 带照片的场景把“其他”格子的原始像素另存一份，给 lossy_proxy.py 用（用完即删）。
  case $n in web_code_*|photo_*) FOLIO_DUMP_OTHER=out/$n.tiles one "$n" "$n" ;; *) one "$n" "$n" ;; esac
done
FOLIO_CELL=9:5 one term_build_1x cell_term_build_1x
for n in term_agent_1x term_scroll_1x term_typing_1x; do FOLIO_CELL=9:7 one $n cell_$n; done
for n in term_agent_2x term_scroll_2x; do FOLIO_CELL=18:7 one $n cell_$n; done
# “只看停住的状态”的变体（out/settled_*.csv），见 src/analyze.rs 里 FOLIO_SETTLED 的说明。
for f in corpus/*.mkv; do
  n=$(basename "$f" .mkv)
  case $n in static_*|video_*) continue ;; esac
  FOLIO_SETTLED=1 one "$n" "settled_$n"
done
