# 02 首幅原图核验与首包反馈

2026-12-12。实验分支 `v1-codex-clear-start` 的 `781fcfa`，集成复测分支 `v1-codex-desktop-check` 的 `c88c6fd`。需要显式启用 `clear-start`。已发出的桌面测试包未改动。

## 问题和度量

固定用户回放为 1440 × 900、H.264。原先 20 Mbps、RTT 180 ms 的两次首图只用 94.244 和 206.894 ms，亮度 PSNR 约 16.68 dB。首次清晰分别等到 1170.968 和 2567.078 ms。原尺寸、编码器 QP 和首帧解码成功都不能直接证明图像清晰。实际验收用还原图与原图的亮度峰值信噪比，沿用本仓库 38 dB 下限和 500 ms 可见模糊期限制。38 dB 是项目门槛，不等于通用感知标准。文字边缘、色度以及后续画面仍要单独测。

## 设计和复现过程

1. 在同次 RGB 采集、同一软件编码线程上，逐次尝试 QP 25、24、20 和现有最低 QP。回解比对完整原图，只有合格的独立 IDR 可以进入这条链，失败的码流不作远端参考。接收端照常解码显示。无到达报告的老版本保留原路径。硬编、缩放、异常格式和失败恢复需要单列验证。
2. 以实际握手 RTT 估算初始发送节奏。参考 [RFC 9002 §7.2](https://www.rfc-editor.org/rfc/rfc9002#section-7.2) 与 [§7.7](https://www.rfc-editor.org/rfc/rfc9002#section-7.7) 的初始窗口与 pacing 量级。当原节奏不足以在一个往返发完初始窗口时才提高，同时受首帧大小、启动探测上限与配置上限约束。没有更改 QUIC 的拥塞窗口。后续使用真实媒体交付，不读取仿真真值。
3. 用既有 `4470478e18e2e176.world` 的前 15 帧复现。原实验首图 808.083 ms，发送端没有收到可采纳的完整测量。提高初始速率和纠错仍出现反向报告丢失。单次实验中 145 个原片仅结算 84 个。首图阶段允许下一份反馈复带最近最多 64 个连续序号的到达记录。超长报告使用原格式回退。发送端按既有发送历史去重，不重算带宽。
4. 此时已能测量，但首图确认时恰遇空反馈，丢包率清零。改为按最近 64 个真实序号计算首图缺口，迟到包可纠正，重复包不额外计数。首图确认后退出。该例首次清晰 438.951 ms、38.66 dB。408.074 ms 时已收到容量下界，包含 43 个缺包，估算从 1 增至 1.5 Mbps。465.601 ms 确认时为 171‰，符合原用例的丢包保护与不额外探测要求。两个缺包指标的时间窗口不同。

## 结果与限制

下表是 `781fcfa` 的媒体时钟，真实 OpenH264 编解码，计算耗时由世界注入。各行首图即首次清晰，未把等待从总时长中扣除。

|回放|首图 ms|首图亮度 dB|时限 ms|
|---|---:|---:|---:|
|20 Mbps，零编码耗时|671.886|38.0412|1000|
|20 Mbps，慢软编模型|772.341|38.0412|1000|
|20 Mbps，慢软编后切换内容|822.354|38.0412|1000|
|700 kbps，慢软编模型|2985.628|38.0412|3000|

首图与反馈定向单测 18 项、六组 E2E 共 10 项通过。窄带仅余 14.372 ms，尚未计入真实连接授权、CPU 核验和物理呈现。不能据此对真机承诺三秒内显示。继续检查弱网交付、反向报告开销、静态细节、长期帧率和接入兼容性。新旧指标逐场景核对，尚未放行默认启用。

```sh
cargo test --release --locked -p peerdesk-core --lib -- first_flight early_reports
cargo test --release --locked -p peerdesk-e2e --features clear-start --no-fail-fast \
  --test verified_first_picture --test startup_blur_gate --test start_probe_permission \
  --test recorded_idle_restore --test recorded_refinement --test recorded_scene_change
cargo run --release --locked -p peerdesk-e2e --features clear-start --example desktop_metrics -- \
  crates/e2e/bench/user-startup-2026-12-10/worlds/*.world
```

## 容量与静止探测

`8616013` 用 `--features clear-start` 和 `--first-flight=verified` 记录正常软件 H.264 首图路径。75 条为微软 MMSys 2024 的开发样本，输入为仿真桌面、固定 RTT 180 ms、首帧建模耗时 112650 μs。录制包第一帧 227442 B，减去 6 B 帧头，裸 IDR 为 227436 B。世界中首图发送量含数据报和无线纠错共 269714 B。后者不含重传。单独校验 IDR 长度，编码参数变化后需要重新量取。

第一轮 75 场有 8 场在 1 秒内、34 场在 3 秒内达到清晰首图。20 场直到 10 秒结束仍无画面。逐段积分前三秒容量，即使忽略 CPU、传播、丢失、协议和纠错，仍有 40 场装不下这张 IDR。最小容量 750 B。该结论只约束当前画面与编码输出，不能替代其他编码方案的实测。所有超时都保留为失败。

唯一有容量但超过 3 秒的样本是 ms24-01694，结果为 3019.009 ms。首图未交付时，两秒静止计时已经开始独立排入探测包。在 `v1-codex-adaptive-start` 的 `1517381` 中，仅在首图控制器占有探测时延后到期的静止探测，交付后重新计时。原测试先失败，修改后相关 21 项通过。该样本改善到 2968.191 ms，用户 700 kbps 场景从 2985.628 降到 2919.911 ms，宽带三场未变。全 75 场有 35 场在 3 秒内清晰，20 场仍未出图。与前一轮相比，32 场首图更快、8 场更慢，7 场终点画质下降、10 场流量上升。仍不符合逐项门槛。

```sh
cargo run --locked --release -p peerdesk-e2e --features clear-start --example desktop_metrics -- \
  --first-flight=verified ../wan/*.world > verified.csv
python3 -I scripts/mmsys_startup_budget.py verified.csv --manifest ../wan/manifest.csv --arm verified
```

这里的 `../wan` 指按[既有配置](00-first-compare.md)生成的同一批世界。仿真工具同时校验冻结世界、文件摘要、工作负载和开发分组，未使用留出集选择阈值。
