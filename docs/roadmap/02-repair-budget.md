# 02　给首图尾片补发预留一次往返

2026-12-13。实验分支 `v1-codex-first-train`。沿用[到达时钟实验](02-progress-clock.md)、[逐阶段检查](02-flight-phases.md)和[微软数据使用说明](00-network.md)。所有实验都显式选择，未将任何一组设成默认。以下对照的起点是 `arrival-rows`，不是已发布客户端。

## 先查反例

144 场中的 48 场在避免过早补发后更早看到画面。但另取 75 段开发轨迹，原始改动在 13 段有退步。在窄带场景里，一个包的发送时间可以接近一次 RTT；在长 RTT 下，同样的等候又可能让真实丢包错过补发。需要分清最新一次有进展的时刻、本轮预算、实测到达速率。

- 缩短首批后，第一批丢一片时只收到两片，速率可能一直停在较低值。`a551d51` 先复现两例失败。`68520c9` 允许两片只恢复先前上限，收到完整三片才试探更高的速率。ms-09235 种子 5 仍从 265.005 ms 增至 334.783 ms。66 ms 时按早期样本从 1,493,360 提至 3,764,705 bps，补发从 5 增至 11，4 个补发包在线路丢失，未发生队满。不能只按最短时间或平均值选方案。
- `4b37919` 固定了额外等待 540 ms 超出可用 360 ms 的反例。`90fba92` 按原片发送时刻限制额外等待，75 场恢复，但在 144 场有两场更慢、一场显示时的质量更差。接收端组帧按上次进展判断闲置，H.264 关键帧还另有宽限，不能把发送端的预算当作接收端从第一片起算的绝对过期时刻。
- `a63ba35` 再现尾片在持续到达时提前重发。`90b8546` 从本机收到有效的新进展时算下一片的预计到达时间。对端时钟只用于比较原片先后。本机从帧时限扣除 RTT 和排队后，还要留出一次补洞 RTT。余额不足则不延长常规等待。重复报告和补发包不可推迟时限。已确认更晚发出的原片时，不再额外等较早的缺口。
- `fdd66c3` 将[尾片计时](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/fdd66c3/crates/core/src/media/first_flight/tail.rs)从容量估计拆开。拆前和拆后的 144 场首次显示 CSV、75 场完整回放 CSV 分别逐字节相同。

## 实测

固定旧 144 场世界、种子与 H.264，按首次真正显示时刻对照采集原稿和届时桌面。1 秒清晰还要求桌面内容未过时，两份 PSNR 均至少 38 dB。各列独立计算，不能把绝对门槛失败和相对退步相加。

|策略|1 秒内清晰|首显更晚|当前画面低于 36 dB|首显时源已变|
|---|---:|---:|---:|---:|
|arrival-rows|108|0|9|36|
|arrival-progress|132|0|0|12|
|calibrated-rows|127|75|0|17|
|calibrated-wide|132|1|0|12|
|bounded-progress|132|2|8|12|
|fresh-progress|132|0|0|12|

最后一组 93 场在 500 ms 内清晰，最早 204.564 ms，中位 286.472 ms，P95 1626.958 ms，最晚 1708.247 ms。12 场过时都在 ms-02683，最低 36.4395 dB。这里从仿真媒体开始计时，未测真实拨号、显示器扫描或真实硬编。

再取 75 段开发轨迹，静止 1440×900、建模 RTT 180 ms、编码参数 150 ms、时长 10 秒。用真实 H.264 和行间复制色层，首幅净荷 43,571 B，详见[编码开销](02-rows-replay.md)。这些实验均未满足全部绝对门槛。

|策略|1 秒内|3 秒内|全程无图|任一指标退步的世界数|
|---|---:|---:|---:|---:|
|arrival-rows|29|58|4|0|
|arrival-progress|29|58|4|13|
|short-progress|22|51|5|69|
|calibrated-rows|22|54|5|69|
|calibrated-wide|29|58|4|13|
|bounded-progress|29|58|4|0|
|fresh-progress|29|58|4|0|

`fresh-progress` 在这 75 场除实验名外与原始行间复制结果完全相同。没有解决首幅太大、启动超时或无图。没有动留出集。

## 首图改善后的整场代价

`arrival-progress` 完整 144 × 22 阶段与首显短跑的首次时刻和采集质量 144/144 一致，与届时桌面的质量仅 132/144 一致。相对 `arrival-rows`，48 场共 938 段至少一项退步。327 段显示帧率更低，450 段显示质量 P10 更低，420 段采集到显示 P95 更长，119 段冻结增多，480 段流量更大。无新图阶段 686 → 658，不能给这些阶段补造延迟或 PSNR。

`fresh-progress` 的 12 场预选子集共 264 段，已有 4 场 77 段退步。随后在 `fdd66c3` 补齐相同 144 场的 3,168 段。去掉策略标签 `first_flight` 后，`fresh-progress` 和 `arrival-progress` 每行的其余字段完全相同。这一结论限于这套输入，不能外推到上表的 75 条轨迹。

`fresh-progress` 对 `arrival-rows` 仍有 **48 场、938 段** 至少一项退步。实显帧率、P10 画质、P95 延迟、冻结和发送字节的退步段数分别为 327、450、420、119、480。多个指标可在同一段退步，不能把列相加。658 段没有显示新帧，21 段由有图变无图，49 段由无图变有图。两边都有显示样本的只有 2,461 段。保留原门槛和默认策略，后续先找出第一处补发次序差异，再按同一世界和阶段检验。

## 复验

在 `fdd66c3` 执行。核心库 618 项和指标导出 7 项通过。五组 Python 校验共 32 项通过。两组定向 Clippy 通过，依赖的网络库另有 4 条警告。诊断输出返回 3；75 场的门槛检查返回 1，保留失败结果。

```sh
cargo build --locked --release --offline -p peerdesk-e2e --features clear-start --example desktop_metrics
python3 -IB scripts/mmsys_worlds.py --cases all --out wan --sizes 1440x900 --rtt-ms 180 --seconds 10 --fps 30 --workload startup --encode-us 150000
worlds=crates/e2e/bench/ms144/worlds
for arm in arrival-rows arrival-progress fresh-progress
do
  target/release/examples/desktop_metrics --first-flight="$arm" --startup-events --until-first "$worlds"/*.world > "$arm-prefix.csv"
  target/release/examples/desktop_metrics --first-flight="$arm" --startup-events "$worlds"/*.world > "$arm-phase.csv"
  target/release/examples/desktop_metrics --first-flight="$arm" --startup-events wan/*.world > "$arm-wan.csv"
done
python3 -IB scripts/compare_first_visible.py arrival-rows-prefix.csv fresh-progress-prefix.csv --before-arm arrival-rows --after-arm fresh-progress --worlds "$worlds" --prefix
python3 -IB scripts/compare_first_flight_phases.py arrival-rows-phase.csv fresh-progress-phase.csv --before-arm arrival-rows --after-arm fresh-progress --worlds "$worlds"
python3 -IB scripts/mmsys_startup_compare.py arrival-rows-wan.csv fresh-progress-wan.csv --before-arm arrival-rows --after-arm fresh-progress --manifest wan/manifest.csv
```
