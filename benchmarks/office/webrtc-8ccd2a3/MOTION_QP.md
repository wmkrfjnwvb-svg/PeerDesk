# 大帧之后的三帧为什么看不清

**两种软件 H.264 调整都不合入。** 限制变化帧 QP 会挤占发送时间，减缓 QP 上升也没有带来可重复的按时可见收益。每轮三个网络组各自均为 0/6，局域网均为 6/6。产品基准、原生 WebRTC 和评分规则不变。硬件编码效果与 v1 同条件画质仍未验证。

## 查看 10 倍慢放

下载 [PeerDesk-10x.zip](PeerDesk-10x.zip)，解压后用浏览器打开 HTML，点击播放即可离线观察。页面展示原始仿真时间线，提供 F1、U、D、E 首轮 marker、四组网络、两条路径和 16 个显示相位。没有录制桌面视频。慢放只改变回看速度。各相位共用一次传输，不能当成 16 次独立试验。

在 4G 直连、F1、相位 0 的第 51 次滚动中，帧 61 的访问单元为 3,154 字节，预算为 1,093 字节，QP 为 42。该帧已经解码，显示前又被更新画面覆盖。接下来三次操作的画面在显示时均未能从像素读回标记，访问单元分别为 208、342、331 字节，QP 分别为 51、49、47。两类失败的处理方向不同。这个片段能说明时间顺序，不能单独推断因果或文字清晰度。

## 试验设计与结论

以 F1 `be9355b0b5f662a4ea7d13c8dc8a13ed262d98bc` 为共同起点，使用同一 SDK。D 在软件外部码控、半分辨率变化帧上把最终 QP 限在 44，避免二次重编突破上限。E 在尺寸与分配稳定时，只减缓首次超支后的上调幅度，保留持续超支或降带宽时的响应。对应提交为 D `73ea7c7558281b11bcf5306a5913cddcef3c272d` 和 E `ef8a80726516059b308d6493bd6fb08ba004bc87`。

每轮广域网交互按 8,640 条输入及显示相位组合计。可见要求从实际像素读回，未识别项仍在覆盖率分母内。P95 仅统计可见项。数字错误按各自可评分位数列出，不能直接用错误个数判断可读性。

| 版本 | 广域网按时可见 | 最终可见 | 数字错误 / 评分位数 | 4G 直连可见 P95，预算 169.4 ms | 稳态新图 FPS | 间隔 P99 |
|---|---:|---:|---:|---:|---:|---:|
| F1 首轮 | 6003 | 6785 | 5264 / 17664 | 294.8 ms | 15.68 | 416.7 ms |
| D 首轮 | 5553 | 6774 | 4368 / 17664 | 321.9 ms | 19.90 | 316.7 ms |
| E 首轮 | 6052 | 6824 | 5312 / 18432 | 181.3 ms | 19.58 | 200.0 ms |
| F1 复跑 | 6122 | 6678 | 6976 / 18432 | 293.8 ms | 17.71 | 250.0 ms |
| E 复跑 | 5707 | 6803 | 5296 / 18432 | 279.2 ms | 17.97 | 416.7 ms |

扩展组包括第 25 至 120 项中所有 32 个 marker 任务，两版均为 0/32。只计三组广域网，E 相对 F1 在 102,400 条输入与相位组合中，最终可见从 82,470 增至 83,213，按时可见从 78,201 降至 77,620。微软少 288，4G 少 315，5G 多 22。网络输入相同仍可能出现不同的控制包长度、排队与反馈轨迹，应保留配对复跑结果，不能挑其中一轮。所有试验和复跑均与产品基准分开。

[首轮](motion-qp-trials.tsv) · [复跑](motion-qp-repeat-trials.tsv) · [扩展](motion-qp-extra-groups.tsv) · [输入归因](motion-qp-action-summary.tsv)

## 从原始分卷复核

先在同一个 Bash 会话内执行 [显示试验](DISPLAY.md) 末尾的解包、复制和核验步骤。接着执行以下命令。逐输入明细共 184,512 行数据，含之前的 F1 和 U 对照。归档内另有软件编码与 Rust 测试日志。

```bash
mkdir "$root/damped-repeat-pair" "$root/damped-32"
ln -s ../duo-repeat-pair/coalesce-24 "$root/damped-repeat-pair/coalesce-24"
for name in detail damped damped-repeat damped-extend; do
  python3 -IB scripts/webrtc/archive.py "$d/$name-logs"
  target="$root"
  if [ "$name" = damped-repeat ]; then target="$root/damped-repeat-pair"; fi
  if [ "$name" = damped-extend ]; then target="$root/damped-32"; fi
  cat "$d/$name-logs"/logs.tar.zst.part* | tar --zstd -xf - -C "$target"
done
cp "$d"/{motion_qp.py,slow_view.py,slow_view.html} "$root/"
python3 -IB "$root/motion_qp.py"
python3 -IB "$root/action_chain.py" --out verified-qp --extra D=detail-24@73ea7c7558281b11bcf5306a5913cddcef3c272d --extra E=damped-24@ef8a80726516059b308d6493bd6fb08ba004bc87
for file in "$d"/motion-qp-*.tsv; do
  if [[ "$file" == */motion-qp-action-summary.tsv ]]; then continue; fi
  cmp "$file" "$root/${file##*/}"
done
cmp "$d/motion-qp-action-summary.tsv" "$root/verified-qp/action-summary.tsv"
python3 -IB "$root/slow_view.py" "$root/verified-qp" "$root/slow.html"
unzip -p "$d/PeerDesk-10x.zip" PeerDesk-10x.html | cmp - "$root/slow.html"
```
