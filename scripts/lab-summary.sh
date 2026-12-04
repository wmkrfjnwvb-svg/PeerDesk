#!/usr/bin/env bash
# 真机实验室的运行摘要（Markdown，写到标准输出）：连上没有、往返延迟、收到的帧数、码率、主要统计行。
# 用法：lab-summary.sh <日志目录> <Windows 地址> <macOS 地址>
set -u
dir="${1:?日志目录}"
win_ip="${2:-?}"
mac_ip="${3:-?}"
host="$dir/lab-logs-host-windows"
view="$dir/lab-logs-viewer-macos"

echo "## 真机实验室 第 1 步：连通性"
echo
[ -f "$host/host-source.txt" ] && echo "- 被控端画面来源：$(cat "$host/host-source.txt")（demo 是合成画面，只用于测连通、往返延迟和码率，不代表真实画面）"
[ -f "$host/host-screen-failed.out" ] && { echo "- 真实屏幕采集失败："; echo '```'; cat "$host/host-screen-failed.out" "$host/host-screen-failed.err" 2>/dev/null; echo '```'; }
echo "- 被控端 Windows 局域网地址 \`$win_ip\`，控制端 macOS 局域网地址 \`$mac_ip\`"
if [ -f "$view/connect.out" ] && grep -q '会话结束' "$view/connect.out"; then
  echo "- 结果：**连上了**（直连地址）"
else
  echo "- 结果：**没连上**。两台机器的地址和子网见上；控制端最后一次输出："
  echo '```'
  tail -n 15 "$view/connect.out" 2>/dev/null || echo "（没有输出）"
  echo '```'
fi
echo
if [ -f "$view/connect.out" ]; then
  echo "### 控制端（macOS，命令行）输出"
  echo '```'
  cat "$view/connect.out"
  echo '```'
fi
if [ -f "$host/host.out" ]; then
  echo "### 被控端（Windows）输出"
  echo '```'
  cat "$host/host.out" "$host/host.err" 2>/dev/null
  echo '```'
fi
log="$host/peerdesk.log"
if [ -f "$log" ]; then
  echo "### 被控端统计（每秒一行）"
  # 平均码率：“发送 帧 N … 画面 X kbps 线上 Y kbps … RTT Z ms”
  grep -F '发送 帧' "$log" | awk '
    { for (i = 1; i <= NF; i++) { if ($i == "帧") f += $(i+1); if ($i == "画面") { v += $(i+1); n++ } if ($i == "线上") w += $(i+1); if ($i == "RTT") r += $(i+1) } }
    END { if (n) printf "- %d 秒统计：共发出 %d 帧，平均画面 %.0f kbps，线上 %.0f kbps，平均 RTT %.1f ms\n", n, f, v/n, w/n, r/n }'
  echo '```'
  grep -F '发送 帧' "$log" | head -n 5
  echo '...'
  grep -F '发送 帧' "$log" | tail -n 5
  echo '```'
fi
echo "- 帧日志：被控端 $(grep -c '^E ' "$host/frame-host.log" 2>/dev/null || true) 帧交给编码器；控制端显示 $(grep -c '^S ' "$view/frame-viewer.log" 2>/dev/null || true) 帧"
