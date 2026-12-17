# 屏幕变化能否在第一次取帧时传给控制端

2026-12-17，开发分支 `h264/adaptive-policy`，基线 `875c69a3`。本次只改采集交付和主机会话的判断，保持网络策略、编码器、定时器和屏幕权限边界。

**静止后第一次变化有时要多等一拍，短暂变化甚至会消失。** 本地 10 fps 回环中，持续变白到控制端收到白色的中位时间从 104.738 ms 降至 2.608 ms，两组均发送 716 B 视频。只持续一次采样的闪白原来四次均漏，改后四次都到达，代价是多送一幅有效画面。其他帧率和真机显示耗时仍待测。

## 第一处差异在取帧

原先主机先读序号、再取图。平台的序号表示最近一次交给会话的画面，取图时才从采集线程刷新。因此新像素 B 第一次交付时，主机拿到的仍是 A 的序号。若 B 已恢复为 A，下一拍主机即使发现变化，也只能编码恢复后的 A。此时还没产生 B 的网络包，不能靠重传找回。

用脚本让读数停留、连续跳过 3 到 4，再到 5。每列是一轮会话取样。

| 观察项 | 1 | 2 | 3 | 4 | 5 | 6 |
|---|---:|---:|---:|---:|---:|---:|
| 交给会话的像素 | 1 | 2 | 2 | 4 | 4 | 5 |
| 取帧前读到的序号 | 1 | 1 | 2 | 2 | 4 | 4 |
| 随帧交付的序号 | 1 | 2 | 2 | 4 | 4 | 5 |

[平台采集](../../crates/platform/src/capture.rs)在同一把锁下取得画面、内容序号和采集代号。变化读数和图像始终来自同一次发布。已有缓存仍会回收，静止时跳过替换。[主机](../../crates/net/src/host/capture.rs)只与相邻样本比较，同代内有序号用序号，无序号比像素，采集重开或切换判断方式时重新识别。旧的第三方来源可能提供实时变化计数，默认保留先读计数再取帧，避免把未来的变化记到旧图上。

[会话包装](../../crates/client/src/gui/session.rs)原本只转发单独的取帧操作，测试中丢了序号 37 和采集代号 5。现在透传完整样本，首帧前已踢出时不读屏、不宣告建立。主机在取样前后检查授权代，采集重开不会授予新权限。

## 两种验证各自能说明什么

1. 在隔离的 Xvfb 上跑 Linux X11 采集，三轮各 12 次窗口换色。[原始读数](evidence/2026-12-17/capture/colors.csv)中，首个含新像素的样本有 36/36 次预读序号仍等于上一幅，随帧序号 36/36 已更新。这里只测序号是否匹配，无法据此推算用户漏帧率。
2. [同一回环程序](evidence/2026-12-17/capture/pulse.rs)使用脚本源模拟两种取号顺序，真实 QUIC、H.264 软编解码和控制端接收。320×240、10 fps，前十次黑色，第十一次变白。交替测试顺序，共四组成对比较。[全部 16 条记录](evidence/2026-12-17/capture/quic.csv)保留到达次序和未到达项。计时从第十一次取样到控制端首次提交白画面给 `ScreenSink::present`，不包含屏幕扫描显示，未看到白色的样本不参与时延计算。

| 内容 | 取号 | 看到白色 | 到达中位数 | 发送 / 交付帧数 | 每次会话视频字节 |
|---|---|---:|---:|---:|---:|
| 持续变白 | 预读 | 4/4 | 104.738 ms | 5 / 5 | 716 |
| 持续变白 | 随帧 | 4/4 | 2.608 ms | 5 / 5 | 716 |
| 一拍后恢复 | 预读 | 0/4 | 无样本 | 5 / 5 | 455 |
| 一拍后恢复 | 随帧 | 4/4 | 1.920 ms | 6 / 6 | 994 |

均无坏帧和过期帧。短暂变化组每次多用 539 B，有效内容不同，不能记为流量无退步。两项分开验证，尚未串起实体屏幕、跨网传输和最终显示。

## 复核

在仓库根目录运行离线核对。X11 用独立虚拟显示器，避免操作用户桌面。

```sh
python3 -I docs/roadmap/evidence/2026-12-17/capture/check.py
xvfb-run -a -s '-screen 0 1024x768x24 -nolisten tcp' cargo test -p peerdesk-platform --test live --locked -- --ignored --test-threads=1 --nocapture x11::sampled_color_and_counter_move_on_the_same_read
cargo test -p peerdesk-net --test frame_wake --test loopback --test quiet --test reaction -- --test-threads=1
```

重跑回环时，在临时工作树执行以下命令。测试使用现有回环辅助代码，两个分组仅改变所交序号的读取时点。系统调度影响实际耗时。

```sh
set -eu
probe=crates/net/tests/sample_probe.rs
test ! -e "$probe"
cat crates/net/tests/loopback.rs docs/roadmap/evidence/2026-12-17/capture/pulse.rs > "$probe"
for run in 1 2 3 4; do
    if [ "$((run % 2))" = 0 ]; then export REVERSE=1; else unset REVERSE; fi
    cargo test -p peerdesk-net --locked --release --test sample_probe -- sample_pulse --nocapture
done
```

下一步分开记录新图交付、允许开编、实际开编与首次呈现，检查提前唤醒撞上帧率限制后有没有再等一拍。继续保留编码成本、流量与等待三项门槛。
