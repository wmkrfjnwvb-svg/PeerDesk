#!/usr/bin/env bash
# F4 的量尺：画面、终端、文件三条连接在同一条限速链路上抢带宽（docs/research/F4-flow-control.md）。
#
# 真实二进制：一个被控端（--terminal，采集 Xvfb 里的真实屏幕、注入真实键鼠），同一个控制端身份开三条连接：
#   画面  peerdesk connect --type-every 100   每 100 ms 往 xterm 里打一个字母，量“操作到画面”和卡顿
#   终端  peerdesk connect --terminal-echo 200 每 200 ms 在远程终端里打一个字母，量回显
#   文件  peerdesk connect --get <大文件>      下载，每秒报告进度；--put 上传（同一条文件连接上可以同时上传、下载）
# 三条连接各从瓶颈链路（scripts/flow-link.py）的一个前端端口进去，共用一个先进先出的瓶颈队列。
# 为什么不用 tc：这台开发机的内核没有 netem 和 fq（加不了延迟），而且要量每个包在瓶颈里排了多久，
# 见 flow-link.py 的说明。整个实验在自己的网络命名空间里跑（干净的回环，不和别的会话抢端口）。
#
# 屏幕上是一个 xterm：前台 `cat` 接住打的字（回显就是画面变化），后台每 3 秒打出 50 行真实的源代码
# （中英混排，相当于翻一页日志，画面一下子要很多码率）。两个坑（量尺自己的毛病，2026-12-06 查清）：
# - xterm 的行列要放得进屏幕：210×56 比 720 像素高，翻页后光标落到屏幕外，打的字看不见，
#   “操作到画面”变成等下一次翻页（中位 0.8 s），像是采集坏了。42 行刚好放下。
# - 要用 UTF-8（LC_ALL=C.UTF-8、-u8）：否则中文的字节被当成 8 位控制字符（0x90 开始设备控制串、
#   0x9B 是 CSI），xterm 吞掉后面的输出，还往终端里回答查询。
#
# 场景（时间是秒，从这次运行开始算）：
#   term        只有终端 0–10                       回显的基线（空闲）
#   pic         只有画面 0–15                       输入延迟、卡顿的基线
#   pic+file    文件 0–18，画面 2–17                验收 1：开着画面传文件
#   file        只有文件 0–15                       验收 2：吞吐、排队
#   term+file   文件 0–13，终端 2–12                验收 3：传文件时打字
#   switch      文件 0–30，画面 10–20               验收 4：中途开、关画面后多久让出、还回
#   up          只上传 0–15                         控制端限上传（第 3 步）：上行的吞吐、排队
#   up+down     同一条文件连接同时上传、下载 0–15   用往返做延迟控制时两个方向会互相让，量出来
#   pic+up      上传 0–18，画面 2–17                输入走上行：上传排满上行时操作到画面变慢多少
# 默认只跑前 6 个（第 1 步的基线）；上传的 3 个用 CASES 指定。
#
# 用法：sudo scripts/flow-lab.sh [peerdesk 二进制，默认 target/release/peerdesk]
#   NETS="10:20 50:50 200:100"   速率 Mbps:往返 ms[:上行 Mbps[:随机丢包 %]]（默认 10/50/200 × 20/50/100 共 9 种）
#                                例如 50:50:10 上行只有 10 Mbps；50:50::2 两个方向出了瓶颈各随机丢 2%（Wi-Fi 那种）
#   CASES="pic file"             只跑这些场景
#   REPEAT=3                     每种跑几次（看噪声）
#   BUF_MS=200                   瓶颈队列上限（按排队时间算）
# 结果在 $OUT（默认 target/flow-lab）：rows.jsonl（每次运行一行）、summary.md（表），每次运行的日志在子目录里。
set -euo pipefail
cd "$(dirname "$0")/.."
BIN=${1:-target/release/peerdesk}
OUT=${OUT:-target/flow-lab}
NETS=${NETS:-"10:20 10:50 10:100 50:20 50:50 50:100 200:20 200:50 200:100"}
CASES=${CASES:-"term pic pic+file file term+file switch"}
REPEAT=${REPEAT:-1}
BUF_MS=${BUF_MS:-200}
DISPLAY_NUM=${DISPLAY_NUM:-:93}

if [ "$(id -u)" -ne 0 ]; then
  echo "错误：需要 root（网络命名空间、实时优先级）。解决办法：sudo $0 $*" >&2
  exit 1
fi
for tool in ip python3 Xvfb xterm chrt; do
  command -v $tool >/dev/null || { echo "错误：缺少 $tool。解决办法：apt install iproute2 python3 xvfb xterm util-linux" >&2; exit 1; }
done
[ -x "$BIN" ] || { echo "错误：找不到 $BIN。解决办法：cargo build --release -p peerdesk" >&2; exit 1; }
BIN=$(cd "$(dirname "$BIN")" && pwd)/$(basename "$BIN")

# 自己进一个新的网络命名空间再跑
if [ -z "${FLOW_LAB_NS:-}" ]; then
  ns=pdflow-$$
  ip netns add "$ns"
  trap 'ip netns del "$ns" 2>/dev/null || true' EXIT
  ip netns exec "$ns" env FLOW_LAB_NS="$ns" OUT="$OUT" NETS="$NETS" CASES="$CASES" REPEAT="$REPEAT" \
    BUF_MS="$BUF_MS" DISPLAY_NUM="$DISPLAY_NUM" "$(pwd)/scripts/flow-lab.sh" "$BIN"
  exit
fi
ip link set lo up

rm -rf "$OUT" && mkdir -p "$OUT"
OUT=$(cd "$OUT" && pwd)
SHM=/dev/shm/pdflow-$$
mkdir -p "$SHM/dl" "$SHM/up"
pids=()
cleanup() {
  for p in "${pids[@]}"; do kill "$p" 2>/dev/null || true; done
  wait 2>/dev/null || true
  rm -rf "$SHM"
  chmod -R a+rX "$OUT" 2>/dev/null || true
}
trap cleanup EXIT

# 被下载的大文件：稀疏文件，不占内存和磁盘（读出来全是 0；传输加密，内容不影响速度）
truncate -s 8G "$SHM/big.bin"
# xterm 里翻页用的真实文字
cat crates/*/src/*.rs > "$OUT/text.txt"

Xvfb "$DISPLAY_NUM" -screen 0 1280x720x24 -nolisten tcp >/dev/null 2>&1 & pids+=($!)
sleep 1
DISPLAY=$DISPLAY_NUM LC_ALL=C.UTF-8 xterm -u8 -geometry 200x42+0+0 -fa Monospace -fs 10 -bg white -fg black \
  -e sh -c "i=0; (while :; do sleep 3; sed -n \"\$((i*50+1)),\$((i*50+50))p\" '$OUT/text.txt'; i=\$((i+1)); done) & exec cat >/dev/null" \
  >/dev/null 2>&1 & pids+=($!)
sleep 1.5

CTRL="$OUT/ctrl"
mkdir -p "$CTRL"

# 起一个控制端：名字（pic/term/file）、几秒后开始、参数……；退出码写到 $W/<名字>.code
controller() {
  local who=$1 after=$2; shift 2
  (
    sleep "$after"
    set +e
    PEERDESK_DATA_DIR="$W/$who-data" nice -n -10 "$BIN" connect "127.0.0.1:${port[$who]}" --pin "$pin" \
      --data-dir "$CTRL" "$@" >"$W/$who.log" 2>&1
    echo $? >"$W/$who.code"
  ) &
  waits+=($!)
}

run_case() { # 速率 往返 上行速率 随机丢包 场景 第几次
  local rate=$1 rtt=$2 up=$3 loss=$4 case=$5 rep=$6
  W="$OUT/${rate}M-${rtt}ms${up:+-up${up}M}${loss:+-loss${loss}}/$case-$rep"
  mkdir -p "$W"
  PEERDESK_DATA_DIR="$W/host" DISPLAY=$DISPLAY_NUM nice -n -10 "$BIN" host --listen 127.0.0.1:0 \
    --data-dir "$W/host" --open --terminal --source screen >"$W/host.log" 2>&1 &
  local host=$!
  pids+=($host)
  for _ in $(seq 80); do grep -q '^画面来源' "$W/host.log" && break; sleep 0.25; done
  local addr
  addr=$(sed -n 's/^监听 //p' "$W/host.log")
  pin=$(sed -n 's/^指纹 //p' "$W/host.log")
  if [ -z "$addr" ]; then echo "被控端没有启动（$W）："; tail -5 "$W/host.log"; kill $host 2>/dev/null || true; return; fi
  chrt -f 10 python3 -I scripts/flow-link.py --to "$addr" --front pic --front term --front file \
    --rate-mbps "$rate" --up-rate-mbps "${up:-0}" --loss-pct "${loss:-0}" --seed "$rep" \
    --rtt-ms "$rtt" --buffer-ms "$BUF_MS" --ready "$W/ports.json" --out "$W/link.json" &
  local link=$!
  pids+=($link)
  for _ in $(seq 40); do [ -s "$W/ports.json" ] && break; sleep 0.1; done
  declare -gA port
  for who in pic term file; do
    port[$who]=$(python3 -I -c "import json,sys; print(json.load(open(sys.argv[1]))['ports'][sys.argv[2]])" "$W/ports.json" $who)
  done
  local load
  load=$(cut -d' ' -f1 /proc/loadavg)
  waits=()
  local big="$SHM/big.bin" dl="$SHM/dl/$$-$RANDOM" upto="$SHM/up/$$-$RANDOM"
  mkdir -p "$upto"
  case $case in
    term) controller term 0 --terminal-echo 200 --seconds 10 ;;
    pic) controller pic 0 --type-every 100 --seconds 15 ;;
    pic+file)
      controller file 0 --get "$big" --into "$dl" --seconds 18
      controller pic 2 --type-every 100 --seconds 15 ;;
    file) controller file 0 --get "$big" --into "$dl" --seconds 15 ;;
    term+file)
      controller file 0 --get "$big" --into "$dl" --seconds 13
      controller term 2 --terminal-echo 200 --seconds 10 ;;
    switch)
      controller file 0 --get "$big" --into "$dl" --seconds 30
      controller pic 10 --type-every 100 --seconds 10 ;;
    up) controller file 0 --put "$big" --put-to "$upto" --seconds 15 ;;
    up+down) controller file 0 --get "$big" --into "$dl" --put "$big" --put-to "$upto" --seconds 15 ;;
    pic+up)
      controller file 0 --put "$big" --put-to "$upto" --seconds 18
      controller pic 2 --type-every 100 --seconds 15 ;;
    *) echo "未知场景 $case"; return ;;
  esac
  for w in "${waits[@]}"; do wait "$w" 2>/dev/null || true; done
  kill -TERM $link 2>/dev/null || true
  wait $link 2>/dev/null || true
  kill $host 2>/dev/null || true
  wait $host 2>/dev/null || true
  rm -rf "$dl" "$upto"
  local codes=""
  for who in pic term file; do
    [ -f "$W/$who.code" ] && codes="$codes\"$who\": $(cat "$W/$who.code"),"
  done
  printf '{"rate": "%s", "rtt": "%s", "up": "%s", "loss": "%s", "case": "%s", "rep": %s, "buffer_ms": %s, "load": %s, "exit": {%s}}\n' \
    "$rate" "$rtt" "${up:-$rate}" "${loss:-0}" "$case" "$rep" "$BUF_MS" "$load" "${codes%,}" >"$W/meta.json"
  python3 -I scripts/flow-summary.py run "$W" | tee -a "$OUT/rows.jsonl"
}

for spec in $NETS; do
  IFS=: read -r rate rtt up loss <<<"$spec"
  for rep in $(seq "$REPEAT"); do
    for c in $CASES; do run_case "$rate" "$rtt" "${up:-}" "${loss:-}" "$c" "$rep"; done
  done
done
python3 -I scripts/flow-summary.py table "$OUT/rows.jsonl" | tee "$OUT/summary.md"
