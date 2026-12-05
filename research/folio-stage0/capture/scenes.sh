#!/usr/bin/env bash
# 在 Xvfb 里跑真实应用并无损采集。用法：scenes.sh 场景名 [场景名...]；all 表示全部。
# 采集：ffmpeg x11grab，30 fps，libx264rgb -qp 0（RGB 无损）。
# 不用 ffv1 的原因：这台机器上 ffv1 实时编码会丢帧（试采 5 秒丢 6 帧），libx264rgb 不丢；
# 无损性由 verify_lossless.py 逐像素核对。
set -u
cd "$(dirname "$0")/.."
ROOT=$(cd ../.. && pwd)
CORPUS=$PWD/corpus
CAP=$PWD/capture
CHROME=/opt/pw-browsers/chromium-1243/chrome-linux64/chrome
export DISPLAY=:77 LANG=C.UTF-8
W=1920; H=1080

start_x() {
  if ! xdpyinfo >/dev/null 2>&1; then
    Xvfb :77 -screen 0 ${W}x${H}x24 -nolisten tcp >/tmp/folio-xvfb.log 2>&1 &
    sleep 1
    openbox >/tmp/folio-ob.log 2>&1 &
    sleep 1
  fi
  xsetroot -solid '#2e3440'
}
clean() { pkill -f "user-data-dir=/tmp/folio-chrome" 2>/dev/null; pkill xterm 2>/dev/null; sleep 1; }
# 开始采集：grab 名字 秒数（后台跑）
grab() {
  ffmpeg -hide_banner -loglevel error -f x11grab -draw_mouse 0 -framerate 30 -video_size ${W}x${H} -i :77 \
    -t "$2" -c:v libx264rgb -qp 0 -preset ultrafast -threads 2 -pix_fmt bgr0 -y "$CORPUS/$1.mkv" &
  GRAB=$!
  sleep 0.5
}
# term 字号 几何 命令：开一个 xterm（Xft 抗锯齿字体，深色主题）
term() {
  xterm -u8 -fa 'DejaVu Sans Mono' -fs "$1" -geometry "$2" -bg '#1e1e1e' -fg '#d4d4d4' -T "$4" -e bash -c "$3" &
  sleep 1.2
}
chrome() { # chrome 缩放 页面 位置 大小
  # --disable-gpu：Xvfb 里没有显卡，开着 GPU 合成窗口是空白的；关掉后由 Skia 在 CPU 上光栅化。
  rm -rf /tmp/folio-chrome-$1
  "$CHROME" --no-sandbox --no-first-run --disable-gpu --user-data-dir=/tmp/folio-chrome-$1 \
    --force-device-scale-factor="$1" --window-position="$3" --window-size="$4" \
    "file://$CORPUS/pages/$2" >/tmp/folio-chrome.log 2>&1 &
  sleep 6
}
wheel() { # wheel 方向(4上5下) 格数 每格间隔秒
  for _ in $(seq "$2"); do xdotool click "$1"; sleep "$3"; done
}
# 读文档的节奏：滚几格、停下读、偶尔翻页、往回滚
read_page() {
  xdotool mousemove 800 600
  wheel 5 3 0.08; sleep 2.5
  wheel 5 6 0.06; sleep 3
  wheel 5 2 0.12; sleep 2
  xdotool key Next; sleep 3
  wheel 5 10 0.05; sleep 3.5
  wheel 4 5 0.07; sleep 2.5
  wheel 5 8 0.06; sleep 3
  xdotool key Next; sleep 2.5
  xdotool key Next; sleep 3
  wheel 5 4 0.1; sleep 2.5
  wheel 4 12 0.05; sleep 3
  wheel 5 15 0.05; sleep 3
  xdotool key Next; sleep 3
  wheel 5 5 0.08; sleep 2
}
less_keys() { # 在 less 里翻：逐行、半页、整页，带停顿
  for _ in $(seq 8); do xdotool key j; sleep 0.12; done; sleep 2
  xdotool key space; sleep 3
  for _ in $(seq 20); do xdotool key j; sleep 0.06; done; sleep 2.5
  xdotool key d; sleep 2; xdotool key d; sleep 2.5
  for _ in $(seq 10); do xdotool key k; sleep 0.08; done; sleep 2
  xdotool key space; sleep 3; xdotool key space; sleep 3
  for _ in $(seq 30); do xdotool key j; sleep 0.05; done; sleep 3
  xdotool key b; sleep 2.5
  xdotool key space; sleep 3
  for _ in $(seq 15); do xdotool key j; sleep 0.1; done; sleep 2
  xdotool key space; sleep 3
}

scene() {
  local s=$1
  start_x; clean
  echo "== $s"
  case $s in
  static_term)
    term 11 170x52+40+30 "head -c 6000 $ROOT/crates/term/src/engine.rs; sleep 30" t; sleep 2
    grab $s 4; wait $GRAB ;;
  static_web_1x|static_web_2x)
    sc=${s##*_}; sc=${sc%x}
    chrome "$sc" code.html 60,30 1500x1000; xdotool mousemove 800 600; wheel 5 8 0.1; sleep 4
    grab $s 4; wait $GRAB ;;
  term_build_1x)
    term 11 180x52+20+30 "sleep 2; python3 $CAP/replay.py $CAP/cargo-test-term.jsonl 30 66 1.5; sleep 30" t
    grab $s 70; wait $GRAB ;;
  term_agent_1x)
    term 11 170x52+40+30 "sleep 1.5; python3 $CAP/agent_stream.py $ROOT/crates/term/src/engine.rs 75" t
    grab $s 70; wait $GRAB ;;
  term_agent_2x)
    term 22 86x26+40+30 "sleep 1.5; python3 $CAP/agent_stream.py $ROOT/crates/term/src/session.rs 75" t
    grab $s 70; wait $GRAB ;;
  term_scroll_1x)
    term 11 170x52+40+30 "cd $ROOT && git --no-pager log -p --color=always -n 40 | less -R" t
    grab $s 62; less_keys; wait $GRAB ;;
  term_scroll_2x)
    term 22 86x26+40+30 "less $ROOT/crates/term/src/pty.rs" t
    grab $s 62; less_keys; wait $GRAB ;;
  term_typing_1x)
    cp "$ROOT/crates/term/src/flow.rs" /tmp/folio-edit.rs
    term 11 170x52+40+30 "vim -u NONE -c 'syntax on' -c 'set nu' /tmp/folio-edit.rs" t
    grab $s 62
    xdotool key 2 0 G o; sleep 0.5
    # 打的是仓库里另一个文件的真实代码行，人的打字节奏（每键约 0.11 秒，行间停顿）
    grep -v '^\s*$' "$ROOT/crates/term/src/ring.rs" | grep -v '[^ -~]' | sed -n '20,60p' | while IFS= read -r line; do
      xdotool type --delay 110 -- "$line"; xdotool key Return; sleep 0.8
    done &
    TYPER=$!; wait $GRAB; kill $TYPER 2>/dev/null ;;
  web_code_1x|web_code_2x|web_cjk_1x|web_cjk_2x)
    pg=${s#web_}; pg=${pg%_*}; sc=${s##*_}; sc=${sc%x}
    chrome "$sc" $pg.html 60,30 1500x1000
    grab $s 66; read_page; wait $GRAB ;;
  switch_1x)
    term 11 150x45+20+20 "python3 $CAP/agent_stream.py $ROOT/crates/term/src/emu.rs 120" agent
    term 11 140x40+500+260 "less $ROOT/crates/term/src/snapshot.rs" pager
    chrome 1 cjk.html 300,60 1400x980
    A=$(xdotool search --name '^agent$' | head -1); B=$(xdotool search --name '^pager$' | head -1)
    C=$(xdotool search --onlyvisible --class chromium | tail -1)
    grab $s 66
    for round in 1 2 3; do
      xdotool windowactivate "$A"; sleep 3.5
      xdotool windowactivate "$C"; sleep 1.5; xdotool mousemove 900 600; wheel 5 5 0.06; sleep 3
      xdotool windowactivate "$B"; sleep 1; xdotool key space; sleep 2.5
      xdotool windowactivate "$A"; sleep 2.5
      xdotool windowactivate "$C"; sleep 2.5
      xdotool windowactivate "$B"; sleep 2
    done
    wait $GRAB ;;
  video_1x)
    chrome 1 video.html 60,30 1500x1000
    xdotool mousemove 800 600; xdotool key End; sleep 1; wheel 4 9 0.1; sleep 2
    grab $s 32; sleep 14; wheel 5 6 0.1; sleep 8; wheel 4 3 0.1; wait $GRAB ;;
  photo_1x)
    # 照片对照：读带照片的页面，在照片附近来回滚
    chrome 1 code.html 60,30 1500x1000
    xdotool mousemove 800 600; wheel 5 6 0.1; sleep 2
    grab $s 32
    wheel 5 4 0.08; sleep 3; wheel 5 4 0.08; sleep 3; wheel 4 3 0.08; sleep 3
    wheel 5 6 0.06; sleep 3; wheel 4 8 0.06; sleep 3; wheel 5 5 0.08; sleep 3
    wait $GRAB ;;
  *) echo "未知场景 $s"; return 1 ;;
  esac
  clean
  ls -la "$CORPUS/$s.mkv"
}

ALL="static_term static_web_1x static_web_2x term_build_1x term_agent_1x term_agent_2x term_scroll_1x term_scroll_2x term_typing_1x web_code_1x web_code_2x web_cjk_1x web_cjk_2x switch_1x video_1x photo_1x"
[ "${1:-}" = all ] && set -- $ALL
for s in "$@"; do scene "$s"; done
