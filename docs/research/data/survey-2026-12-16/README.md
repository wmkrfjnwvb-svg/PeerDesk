# H.264 场景摸排的输入与复核

[结论与业内对照](../../S-performance.md) · [回放入口](survey.py) · [数据来源和许可](../../../../crates/e2e/traces/measurements/README.md#署名与许可)

## 测量配置

源码取 `0ed88d1a` 的 `v1-codex`。运行时直接复用 [P0.3 的构建](../../../../crates/e2e/bench/ms144/README.md)，`git hash-object` 为 `df0ca275f1bff9453ee5527da06cab93ae0edffa`，对应 `5b67273`。其后至取样提交只更新了测试和文档。Linux x86-64，Rust 1.97.0，软件 OpenH264，H.264 同源模式。三项功能开关与 144 场开发基准一致。没有重写原世界、历史冻结表或产品策略。

## 取样清单

本次先列出 6 场接入测试，matrix 目录暂只含这 6 场。extra 的 3,616 场尚未计入当前表格。下表为完整复验的输入范围。

|目录|输入|解释|
|---|---:|---|
|start400|400|微软启动扩展集，含默认启动 75 场|
|extra|3,616|补齐 6,716 个微软开发窗口前 10 秒去重后的 4,016 种输入，按旧哈希核对。没有使用 1,982 通留出数据|
|ext|661|653 个合成分布压力场景和 8 个时间序列对照，按旧世界哈希与来源表关联|
|by-sa|1|单列的布里斯班 RTT 合成压力场景，与上行合计 654 个分布场景和 8 个时序对照|
|office、fps|20、35|微软默认办公和运动组。启动复用 start400。运行配置与旧的 `desktop_metrics` 不同|
|matrix|104|6 种链路 × 4 种负载 × 3 个种子，另补 26 场分辨率与帧率组合、6 场接入带宽测试|
|rdp|3|按微软 30 fps 建议带宽测 PeerDesk 办公，不运行 RDP|

微软和外部静止桌面均为 1440×900、30 fps、10 秒、种子 1。微软为 RTT 180 ms、编码时钟中位数 150 ms。外部分布压力为中位数 7 ms，时序对照另有 150 ms。[早期回放](../../../../crates/e2e/bench/mmsys-startup/observations/replay-4fc78650/README.md)列出原值、归一化方法和输入的代表性限制。按 [窗口映射](../../../../crates/e2e/bench/mmsys-startup/observations/replay-4fc78650/dev-map.csv.gz)中的 `representative` 查询，不把重复输入当作独立样本。外部统计中的 580 场来自 6GSMART-EZ，禁止按 654 场的占比推算用户网络分布。

### 6 秒补测

发送策略统一为 `office`、`wireless`、1 Mbps 起步、30 Mbps 上限、`pacing 0`、RS 纠错、200 ms 队列、对称链路。所有补测使用同一 7 ms 编码耗时模型，解码时钟未额外加延迟。模型只为隔离变量，不能预测真机 CPU 是否能跟上。每个种子同时影响桌面和链路，在相同种子之间比较。每场从冷启动开始，不预热。

|网络名|容量与基础往返时延|额外条件|
|---|---|---|
|lan|300 Mbps，2 ms|无抖动，无注入丢包|
|broadband|30 Mbps，30 ms|每方向 0–1 ms 抖动|
|wifi|40 Mbps，12 ms|1.5 至 3.5 秒改为 6 Mbps、50 ms、每方向 0–12 ms 抖动和 2% 丢包，其他时段每方向 0–3 ms 抖动|
|rome4g|25 Mbps，按罗马 4G 第 9 组 RTT 分位切换|复用 `q-0609` 链路|
|target5g|按德国 TARGET-X 私有 5G 下行吞吐分位缩放，基准 300 Mbps，50 ms|复用 `q-0001` 链路|
|starlink|按维多利亚 Starlink 下行吞吐分位缩放，基准 25 Mbps，50 ms|复用 `q-0635` 链路|
|access、rdp|按报告中的厂商建议带宽设置，30 ms|每方向 0–1 ms 抖动，无注入丢包|

`office` 为打字、滚动、拖窗各 2 秒。`design` 为拖动 2 秒、弹窗后静止 1 秒、继续静止 3 秒。`video` 和 `fast` 都是桌面视频区域每一拍更新，使用不同源帧率。画面推进速度随输入帧率变化，横向比较不同帧率时，同时改变了运动强度。真实游戏和影视要用统一时间轴另验。画面来自 [RealisticDesktop](../../../../crates/e2e/src/content.rs)。

## 如何读表

- 每组的 `results.csv.gz` 保留同次 [batch 原字段](../../../../crates/e2e/examples/batch.rs)和派生指标。`world_hash` 是输入身份，`fingerprint` 用来核对决策结果。`wall_ms` 为本次执行耗时，不是画面延迟。`source_fps` 为仿真输入，`duration_us` 为实际仿真窗口，每拍向下取整到整数微秒。`mbps` 以 `sent_bytes` 计算，含发送方数据报头、纠错、重传和探测，未加外层真实网络协议开销。
- `shown.csv.gz` 按真实交付顺序记录每次仿真显示。`captured_us` 对应编码任务开始，`encoded_us` 为编码完成，`shown_us` 是接收端呈现事件。`width/height` 是该帧编码尺寸。`shown_fps` 为显示事件数除以窗口秒数，包含同源补清晰。`native` 为编码尺寸与源一致的显示事件数，`unknown_size` 单列。静止时低更新率可节省流量，不能据此判卡顿。
- `display_p*_us` 取开编到仿真显示的时长，`interval_p*_us` 取相邻两次显示的间隔。`under150ms` 计前者严格小于 150 ms 的帧数。与 `picture_latency_p95_ms` 的画面变化到显示、输入到物理屏幕的计时起点不同。派生分位取升序第 ⌈p×n⌉ 项。`updates_*hz` 是按[理想显示器](../../../../crates/e2e/examples/motion_metrics/panel.rs)每拍只取最新帧的更新次数，同拍多帧合并，窗口结束不补拍。
- `first_us` 从仿真起点计至首幅，`first_db`、`final_db`、`db_p10`、`db_p50` 按所有显示事件的同源亮度 PSNR 计算，单位 dB。`first36_us`、`first38_us` 是首次达线时刻。`drop36_us` 和 `back36_us` 为首达后首次再低于 36 dB 和再次恢复的时刻。仅在静止桌面解释为清晰回落。`NA` 保留缺失或窗口内未发生，原表的 `-` 不改写。未显示的场次不从分母消失。

## 按原配置复建

先查结果和逐帧表。若需要额外的逐包决策，在仓库根目录使用新目录，以下 Bash 命令会运行完整回放。可先将最后的回放命令限定到所需的一个 `.world` 文件。`collect` 会拒绝缺场的完整归档。

~~~bash
set -euo pipefail
unset PEERDESK_ESTIMATOR PEERDESK_PACE_FACTOR
d=docs/research/data/survey-2026-12-16
python3 -I "$d/test_survey.py"
j=$(mktemp -d)
export CARGO_TARGET_DIR="$j/build"
flags=h264-link-service,h264-batch-confidence,h264-stationary-band
cargo build --locked --release -p peerdesk-e2e --features "$flags" --example batch
b="$CARGO_TARGET_DIR/release/examples/batch"
git hash-object "$b"
python3 -I scripts/mmsys_suite.py "$j/suite"
python3 -I scripts/mmsys_start400.py "$j/start400"
for lane in extra ext matrix rdp; do python3 -I "$d/survey.py" "$lane" "$j/$lane"; done
for lane in start400 ext suite/fps suite/office matrix rdp extra; do
  n=$(basename "$lane")
  "$b" --temporal --archive "$j/log-$n" --jobs 4 --out "$j/$n.csv" "$j/$lane"
done
python3 -I "$d/survey.py" collect "$j" --out "$j/summary"
~~~

本次单独先跑了 `lan-fast-2160p360-s1`，归入 `matrix` 一次。`extra` 按世界哈希顺序分 8 组，每组 452 场。`collect` 同时兼容分组和以上整组运行。逐包日志按 `log-组名/世界哈希` 在运行工作区保留，含 `pacing.csv`、`arrivals.csv`、`feedback.csv`、`opportunities.csv`、`network.csv.gz` 和 `result.csv`。仓库保留输入生成、指标和逐帧显示表。

## 署名

微软容量及丢包轨迹来自 Microsoft MMSys 2024 Bandwidth Estimation Challenge，Khairy 等，[arXiv:2403.06324](https://arxiv.org/abs/2403.06324)，[CC BY 4.0](https://creativecommons.org/licenses/by/4.0/)。本次复用[已有摘录及去重窗口](../../../../crates/e2e/traces/mmsys24/README.md)生成新的回放结果。外部观测的作者、许可、原始 DOI 和处理说明见[数据字典](../../../../crates/e2e/traces/measurements/README.md)。布里斯班单独沿用 [CC BY-SA 4.0](by-sa/NOTICE.md)。合成实验和推论由本项目负责。

默认办公和运动组使用零编码时钟，逐帧表中没有编码尺寸。这两组的 `unknown_size` 等于显示次数，`native` 无法用于计算原尺寸占比。不同编码耗时组分别统计。
