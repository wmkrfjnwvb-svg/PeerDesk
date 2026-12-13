# 00 · 编码首图时并行探测的时间边界

2026-12-13，软件 H.264。独立分支 `codex/h264-prepublish-clock`，重放代码 `a6456a2`，对照为[保留预热](00-h264-first-warm.md) `e0a027c`。**保留为反例。** 能在一部分发布前得到报告，但静态八场的 3 秒内达到 36 dB 从 8/8 降到 6/8，且两场在首达后回落。未改变产品调度或默认仿真。

## 发送方能知道什么

1. [建立会话](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/a6402cb9646e12a0d2845d8397966138968e966b/crates/net/src/host.rs)完成能力协商后，根据 RTT 选画像，以配置和允许载荷初始化发送端。编码任务在 `spawn_encoder` 线程运行，主循环可以在编码期间处理反馈及按节奏发包。[连接统计](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/a6402cb9646e12a0d2845d8397966138968e966b/crates/net/src/node.rs)中的 UDP 字节包含握手和确认，拥塞窗口表示允许在途量。当前发送端没有把建连包与同路径、同方向的逐包接收时间对账，无法从这些量推出首图速率。
2. [起步探测](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/a6402cb9646e12a0d2845d8397966138968e966b/crates/core/src/media.rs)的 `on_frame_bound` 等已交付帧证明至少两倍起步速率。历史直接先探使卡顿次数 76 → 130，见 `set_start_probe` 注释。[只改探测准入](00-ms144-probe-boundary.md)也曾留下退步。共同问题是首探本身会占用首图和后继画面的传输机会。
3. [测试](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/a6402cb9646e12a0d2845d8397966138968e966b/crates/e2e/src/session/early_probe.rs)只在已配置起步探测和组号的布局一仿真中，在首次采集的同一时刻加入一组。采用现有首组尺寸，目标为当前 700 kbps × 4，30 ms 对应 10,500 B，不足 16 包，实际发送 16 × 1,200 B。组号 1 单独计入普通探测，没有替代常规起步组或代它启动下一轮。[节奏器](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/a6402cb9646e12a0d2845d8397966138968e966b/crates/core/src/pacer.rs)先发探测，普通令牌不会抵扣这笔开销。[估计器](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/a6402cb9646e12a0d2845d8397966138968e966b/crates/core/src/framecc.rs)按实际收据和结算规则运行。探测中途不读取动作、编码耗时、容量或丢包轨迹。

媒体零点是建连后的仿真起点。未模拟握手耗时，未改动建连过程。实际系统还受编码线程调度、网络唤醒和传输层排队影响。这里检验的是最早启动机会，不据此声称实机建连提速。

## 首图用得上哪一份反馈

所有注入组 0 至 51.420 ms 交网。下表为[双轨迹](evidence/2026-12-13/h264-prepublish-clock/clock.csv)，时间从媒体起点算，单位 ms。完整实收要求发送端处理了所有 16 包的肯定报告，缺一包记 NA。该列比估计器结算要求严格，丢失也可能结算。发布前确认只统计严格早于发布的肯定报告。

|场景|发布时刻|发布前确认包数|完整实收|原首显|实验首显|
|---|---:|---:|---:|---:|---:|
|20 Mbps 早切窗|291.732|16|251.222|1251.409|952.021|
|20 Mbps 单字|291.732|16|251.222|1163.751|890.637|
|20 Mbps 晚切窗前的静态首图|112.650|0|252.198|981.558|993.629|
|1 Mbps 早切窗|291.732|9|351.014|2927.512|2927.605|
|700 kbps 早切窗|291.732|6|412.293|3954.505|3955.439|
|500 kbps 早切窗，观察 4 秒|291.732|4|NA|NA|NA|
|8db36a 快编码|5.257|0|107.887|480.238|613.909|

- 180 ms RTT 下，重采发生在 133.332 ms，第一份反馈到 192.273 ms 才处理。20 Mbps 早切窗的完整实收到发布尚余 40.510 ms，可供出队决策，来不及改变当前任务的 2,624 B 原编码预算。首个原片的节奏从 875,000 提至 2,450,405 bps。首图组齐从 1201.396 提前到 902.008 ms。停手为 66.666 ms，首显仍需 885.355 ms。单字停手为 99.999 ms，仍需 790.638 ms。两项都未达到停手 500 ms 内 38 dB。
- 8db36a 的首个原片等到组末才能出队，直接阻塞 46.163 ms。其余样本的首包都在发布同刻交网，链路上的串行化及反馈仍有代价。静态八场在发布前均无肯定报告，七场首显变慢，一场加快。427b0e 和 ms24-09002 分别到 3306.912 和 3038.537 ms 才显示。
- 15edc0 第 14 帧已显示 41.719 dB，发送侧超时后第 15 帧用 QP40 修复，降至 27.694 dB。427b0e 第 5 至 7 帧被跳过，第 8 帧 QP51 修复降至 18.337 dB。两场全程前向流量分别从 362,936 和 402,338 B 增至 1,551,874 和 1,549,721 B。增加的流量包含后续细化和修复。布局一增发包会改变随机序列的消费位置，不能把全部波动归于固定的 19,200 B 排队。

已有证据只支持把实收作为有时间戳的发送依据。下一次若尝试更早获取，需同时验证探测可以让出已就绪的原片、部分反馈不被当作完整证据、静态修复不再损坏已交付的清晰画面。

## 复验

在上述代码提交运行。输出目录需尚未创建。普通单测验证原路径无额外组和实验组完整计费。默认首图用例通过 3/3，默认专项通过 7/7，保留已有的忽略项。

```sh
cargo test --release --offline --locked -p peerdesk-e2e --lib early_probe
cargo test --release --offline --locked -p peerdesk-e2e --test startup_blur_gate --test startup_idr_cost
base=crates/e2e/bench/user-startup-2026-12-10/worlds/cd192d2ff9fc7564.world
tmp=$(mktemp -d)
sed -e 's/idle frames=60$/idle frames=1/' -e 's/idle frames=239$/idle frames=298/' "$base" > "$tmp/early.world"
PEERDESK_PROBE_WORLD="$tmp/early.world" PEERDESK_PROBE_OUT="$tmp/out" \
  cargo test --release --offline --locked -p peerdesk-e2e --lib measure_prepublication_probe -- --ignored
```

late 用原文件，narrow 从 early 改为 700000 bps，type 将三段改成 idle 1、typing 2、idle 87。四条短窗均为 early 末段改为 118 帧，1000000 和 weak 分别取 1 Mbps 和 500 kbps，batches 和 loss 在 1.25 Mbps 上分别单独启用 20 ms 批量交付和 100‰ 丢包。静态七场与 ms24-09002 沿用[原采集步骤](00-frame-quality.md)。

原始输出 plain 和 probe 分目录保存。归档中的帧字段取 frames.csv 第一行，组齐取 debug.csv 首次 assembled=1。探测出队取 pacing.csv 的 probe 组 1，按 seq 对 arrivals.csv 实收、feedback.csv 的 arrivals 和 processed_us。wire_forward 与 wire_feedback 分别是全程两份表的 wire_bytes 总和，含应用数据报头。shown_count 与 lowest_db 仅统计实际显示帧，跨动作的最低值不等同于同源回落。时间列单位 µs。显示受解码服务计时影响，复验需同时核对组齐。

按上面命令另跑一次 early，两臂的 pacing、arrivals、feedback 文件分别与初跑逐字节相同。plain 的首显变为 1328.792 ms，其余帧表字段一致。[解码服务](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/a6402cb9646e12a0d2845d8397966138968e966b/crates/e2e/src/decode_time.rs)按 50.013 ms 和真实解码耗时的较大值计费，所以不以一次首显的差值估算网络收益。组齐差为 299.388 ms。
