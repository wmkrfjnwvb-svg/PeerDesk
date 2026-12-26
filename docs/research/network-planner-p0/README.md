# 统一网络调度 P0 续做指南 · 2026-12-26

**最新复核** 见 [T25 与 T26 换窗、430 条 A3、T30 反序操作回环](operation-isolation.md)。换窗与反序操作仍有回退，未开启试验策略。

**第 9 轮** 见[仿真逐场对照和复现](full.md)和[实时回环、219 ms 编码线程复查](worker.md)。[5,527 条桌面对照](evidence/t9-suite.csv)冻结 4,464 → 4,419。固定 98 场的动画冻结 35 → 0，全部冻结 48 → 3。慢解码换窗仍有两轮最长间隔未过，双机 75 ms 未验收。下文各轮均保留各自的基线。

**第 8 轮** 见[回调峰值、同帧编解码和传输长尾](tail.md)。关闭追踪的回环 P95 为 72.943 ms，仍出现一次 219.365 ms 等待，免复制试验默认关闭。

**第 7 轮** 从 `192db2c` 继续，见[输入驱动采集、补清让位与双向 20 ms QUIC 对照](input.md)。两轮开关和测量起点各自独立。下文保留第 6 轮动画冻结的复现方法。

分支 `perf/unified-network-planner`，本轮接手点为 `e2180d90`。第 6 轮只在自有媒体的 H.264 像素仿真里试验 `scroll`。**策略默认关闭。** 产品没有协商这个包类型，没有启用新策略。未合并、未打包。原始基线仍为 `bfd3b88d`。

## 本轮验收范围

本轮固定 98 场按 `off` 与 `scroll` 单开对照。关策略后，98 场的世界哈希、逐帧和阶段输出摘要均与归档一致。启用后，3,152 次变化有 198 次提前，没有变晚或遗漏。逐场最长显示间隔、实显和运动亮度 PSNR P10 均保持不变。动画以外 50 场的逐帧输出未变。

| 指标 | off | scroll |
|---|---:|---:|
| 98 场冻结次数 | 48 | 15 |
| 48 场动画冻结次数 | 35 | 2 |
| 动画 288 次源变化到显示 P50 | 146.936 ms | 135.617 ms |
| 动画 288 次源变化到显示 P95 | 246.955 ms | 188.233 ms |
| 动画最慢一次源变化到显示 | 267.279 ms | 267.279 ms |
| 动画发送字节合计 | 35,679,231 | 32,950,431 |
| W18 实显亮度 PSNR P10 / 中位数 | 43.093155 / 47.328292 dB | 43.093155 / 47.328292 dB |
| W18 源变化到显示 P95 / 冻结 | 42.635 ms / 0 | 42.635 ms / 0 |

动画原有 2,264 幅实显采集全部配对，545 幅更早、460 幅更清晰，另增加 34 幅。全部场次配对 6,955 幅，零变晚、降质或遗漏。分位数按单次等待合并，排除启动首画。冻结沿用仿真定义，等待超过 200 ms 计一次。

**刷新周期仍是风险。** 33 幅独立预览到下一幅呈现的间隔为 0.661–50.585 ms，中位数 15.747 ms。其中 18 幅不足一个 60 Hz 刷新周期，可能被合成器合并。表中的 2 次只代表仿真接收端。下一轮要记录实际呈现和屏幕刷新，不能人为延后下一帧来延长预览。

`motion-00668` 的首动等待由 257.487 降到 186.567 ms。首个变化在 2.999970 秒，3.033303 秒采集第二次滚动，3.052699 秒从本轮可修复的尾部借用一个包位。799 B 的第 587 号包在 3.186537 秒收到并呈现，底帧 31 当时已显示。下一普通帧在 3.200901 秒显示。用 `trace` 的 `feedback.csv`、`pacing.csv`、`arrivals.csv` 配合 `desktop_metrics` 的 `frames.csv` 核对。独立预览没有正常视频帧的开编、切片或解码参考记录。

单看 W18 的 2,434 次源变化，2,428 次在 75 ms 内覆盖。超出的 6 次都在启动指针阶段前 0.5 秒内发起，源编号为 2、3、4、5、6、16，最慢为 167.814 ms。若继续查低 RTT 场景，优先对齐首次覆盖源 3 和源 8 的采集与显示。此次未调整启动策略。

[逐场对照](evidence/t6-scroll.csv)保留所有场次的源变化、画质低分位、冻结、最大显示间隔和发送字节。[逐采集对照](evidence/t6-captures.csv)保留逐场配对计数和两份输出的 SHA-256。源变化必须逐次不晚、不漏，同源同次实显画质不能下降。另外按世界、种子、会话、屏幕、采集源和采集时刻配对，检查画面是否晚到、丢失或降质。只算实际占用显示时间的画面，同一时刻取最后一幅。比较均使用原始精度。

**75 ms 仍待双端实测。** 这里统计源画面变化到接收端呈现。动画 48 场的基础单向时延就有 90 ms。W18 的同一统计也没有覆盖输入上行、应用响应、最终绘制和显示器刷新。不能用这批回放证明真机操作到屏幕刷新的目标已经达到。

## 触发和回退

1. 以 `motion-00668` 为例，基线第 30 帧在 2.993087 秒已显示。3.013486 秒发送端收到的仍是连续前 4 片确认和后续整段缺片请求。该帧累计补发 19,670 B，第 31 帧又补发 21,831 B。发送方没有未来的到达信息，只能用**本轮**前沿是否向前推进、缺片是否正好为后缀、原片是否全部交网及保护状态决策。
2. 仅在高 RTT、连续两帧静态补清占满在途、无已知丢包且没有旧补发时观察滚动。先用当前 RGB 验证单包可表示，下一次变化仍受在途限制才准备预览。沿用 75 ms 作为发端等待上限。超过时限、开始正常编码或换路后，旧预览不能再提交。进度停滞、前缀有洞或出现丢包时走原修复流程。
3. 预览只使用本轮原本能批准的一片补发额度，计实际字节，经同一节奏器、链路、丢包和到达回报。接收端只对当前显示的对应底帧应用，错基、迟到、截断则跳过。预览不会推进解码参考、确认普通帧或消费前台请求。只在离线量尺用保留的帧号 0 关联预览采集。普通视频帧从 1 开始。
4. 后续滚动裁去无用填充。停止后的静态报价受本帧服务和 576 B 上限约束。文字由参考推断深色笔画，按完整内列内容摘要核验后才落笔，失败保留原像素。纯色长行的等差渐变精确还原。没有可发送补丁时保留旧表示的空帧规则。
5. 实验假定独立 RGB 处理资源，预览提交前计入场景编码中位耗时，使用同步像素解码。预览只试一次，当前增量格式还沿用既有启动窗口。尚未验证真实开销、重排丢包下的长期行为、多次滚动、正式协商和双端实机。不要直接用于线上协议。

## 失败记录和下一步

- 第 5 轮 `paired,tail,progress,budget,exposed` 在 00668 降至 186.875 ms，但运动 P10 由 39.057500 降到 39.049985 dB。去掉 `progress` 后仍为 202.757 ms。只做首幅露出区域扩展也会使停手补清晚到。
- 首版预览在 6 场过关，扩到 48 场发现 14 场失败。首先裁去真实滚动帧尾部的填充，再处理 03511 停手后文字的缺口。旧的固定补清包在逐次检查通过后，仍让 00662、00670、05863 的 3 幅同采集静态画面晚 95–946 µs。收紧空白区、验证内列预测、文字补完后限制背景带宽，复测同采集。
- `clock,repair` 与叠加 `scroll` 的 10 场旧口径都通过，但 147、148 打字场景各有两个静态采集时刻变动。147 的第 32 帧从 5,199,948 µs 换到 5,192,377 µs，画质不变。新旧采集键不一致，严格配对未通过，不纳入本轮组合。
- 下一步先看 **motion-00966** 和 **motion-03513**。00966 在变化前 364 µs 已批准首批补发，首片在变化后 137 µs 交网。试撤整批可到 197.216 ms，却遗漏最后两次采集，已撤回。03513 在变化前已有补发交网，底帧 31 在 3.090551 秒才显示，已晚于 2.866638 秒变化后的 200 ms 窗口。需要前移到静态补清报价和首批补发准入，不能从仿真源预知滚动。先复查两场的第一个分歧，再过原 6 场、48 场和 98 场。更大范围和双端实机仍需另行验收。

## 证据与回退原因

[第一阶段](../unified-network-planner.md)与分支起点 `049576cd` 的 98 场输出一致。3,152 次源变化，48 次冻结，其中动画占 35 次。W18 实显亮度 PSNR P10 为 43.093155 dB，源变化到显示 P95 为 42.635 ms，零冻结。另 97 场合并 P95 为 254.954 ms。75 ms 是真机操作目标，回放未覆盖真实输入到屏幕刷新全程。

动画场景单向基础时延 90 ms。基线的 35 次冻结都伴随变化前的第 31 帧静态补清，33 次在变化后 99.999 ms 才采到首个能覆盖变化的画面，另 2 次为 66.666 ms。[逐场数据](evidence/onsets.txt)依次为场名、冻结数、上一源最后显示相对变化时间、覆盖新源的显示和采集相对时间（均为微秒）、覆盖源编号和亮度 PSNR。以 motion-00668 为例，静态帧报价 2,431 B，实际 28,195 B。前台到来时本机队列即使排空，在途和参考依赖仍会挡住开编。仅凭相关性无法认定取消补清就能保画质。

| 历史试验 | 同场结果 | 处理 |
|---|---|---|
| [第 2 轮 clock](evidence/t2-clock.csv) | 7 场中 6 场退步，21 次变化更慢 | 收紧复查条件，避免改变连续输入的采样时机 |
| [第 2 轮 repair](evidence/t2-repair.csv) | cliff-scrolling-150 的 P95 从 347.381 降至 223.054 ms，但一帧从 37.30501 降至 37.02275 dB | 限制为较大父帧、至少两个校验分片且子帧更小 |
| [第 4 轮 clock,repair](evidence/t4-guard.csv) | 10 场无退步，6 次变化更快。cliff-typing-147/148 的 P95 从 270.750 到 262.473 ms，153/155 从 322.712 到 212.566 ms | 保留为候选。滚动 150 回到基准，冻结仍为 6 次 |
| [第 3 轮 tail,forecast](evidence/t3-tail,forecast.csv) | 9 场冻结从 7 次降到 3 次，29 次变化更快，3 次更慢。motion-00668 从 257.487 到 186.870 ms，画质下降 | 不启用 |
| [第 4 轮 tail,progress](evidence/t4-bank.csv) | 6 场动画冻结从 6 次降到 2 次，27 次变化更快，3 次更慢，6 场均有画质退步 | 不启用。检查重复尾部补发减少后，后续帧预算、补清和可见帧序列的变化 |

## 代码职责

- 第二阶段的 `crates/core/src/media/planner.rs` 统一预测输入年龄、RTT、可重叠的编码与队列等待、解码耗时。`crates/e2e/src/session.rs` 执行定时复查。
- 第三阶段的 `media/reserve.rs` 和 `media.rs` 根据交付证据核算前台余量。`forecast`、`reserve`、`progress` 是互斥选项。
- 第四阶段的 `media/arbiter/reference.rs`、`media/repair.rs` 和 `media/network/attempts.rs` 判断参考依赖及尾部补发。第 5 轮的 `paired` 限制到两次静态补清重叠。`crates/net/src/office/{delta,strip,tile}.rs` 试验静态补丁限额（`budget` 上限 3,400 B）、滚动露出区（`exposed`）和细节优先（`detail`）。
- 只有 `crates/e2e/src/planner_trials.rs` 读取环境变量。正式客户端没有启用这些策略。通过验证后再评估在正式会话调用 `MediaSender::set_planner_policy`。

## 换工作机复现

从仓库根目录使用 Bash、Python 3.10+ 和项目锁定的 Rust 工具链。97 个仿真输入随分支保存，W18 复用仓内固定输入。每个开关组合单独建目录。脚本检查二进制、输入和已生成文件的摘要。先检查已有日志，只有缺少逐帧数据才需要重跑对应场次。

```bash
set -e
r=docs/research/network-planner-p0
features=h264-batch-confidence,h264-link-service,h264-stationary-band,h264-recovery-preview,h264-scroll-strip,h264-plan-clock,h264-plan-reserve,h264-plan-repair
cargo build --locked -p peerdesk-e2e --features "$features" --example desktop_metrics --example trace
bin="${CARGO_TARGET_DIR:-target}/debug/examples/desktop_metrics"
out=$(mktemp -d)
echo "$out"
cases=(motion-00668 motion-01662 motion-01623 motion-00658 motion-00966 motion-00662)
guard=(cliff-typing-{147,148,150,153,155} cliff-scrolling-150 gap-00069-1-100-200 motion-00668 motion-01662 mixed-switch-00853-85-typing)
motion=()
while IFS=, read -r name group rest; do
    if [[ "$group" == motion ]]; then motion+=("$name"); fi
done < "$r/evidence/baseline.csv"
PEERDESK_SIM_PLANNER=off python3 -B "$r/replay.py" "$bin" "$out/off" --suite focus
python3 -B "$r/verify_captures.py" "$out/off" "$out/off"
PEERDESK_SIM_PLANNER=clock,repair python3 -B "$r/replay.py" "$bin" "$out/guard" --before "$out/off" --cases "${guard[@]}"
check_scroll() {
    local selection=(--suite focus) pairing=()
    if (( $# )); then selection=(--cases "$@"); pairing=(--cases "$@"); fi
    PEERDESK_SIM_PLANNER=scroll python3 -B "$r/replay.py" "$bin" "$out/scroll" --before "$out/off" "${selection[@]}"
    python3 -B "$r/verify_captures.py" "$out/off" "$out/scroll" "${pairing[@]}"
}
check_scroll motion-00668
check_scroll "${cases[@]}"
check_scroll "${motion[@]}"
check_scroll
```

两道检查有一项退出码为 2 就停止扩场。优先查看 `comparison.csv` 的 `issues` 和 `captures.csv` 的 `later/lower/lost`，用下列命令调查单场。历史轮次的同名开关不保证与当前实现一致。

```bash
k=motion-00668
for mode in off scroll; do
    PEERDESK_SIM_PLANNER="$mode" "${bin%/*}/trace" --temporal --encode --departures \
        "$r/inputs/$k.world" "$out/trace-$mode"
done
python3 -B scripts/paired_frame_display.py --by-capture "$out/off/$k/frames.csv" "$out/scroll/$k/frames.csv"
```

原机历史记录在 `/workspace/network-planner-049576cd/after` 和 `/workspace/unified-p0-bfd3b88d`，本轮工作机逐帧目录为 `/workspace/p0/r6-off` 和 `/workspace/p0/r6`，单场轨迹在 `/workspace/p0/trace/{off,r6}/motion-00668`。跨工作机复现不依赖这些路径。

本轮关联的单测和构建检查可单独运行。三个包共同启用上述特性时，筛选到核心媒体 308 项、仿真 28 项和网络端办公表示 26 项。仿真 Clippy 和开启试验的跨包单测仍有未使用代码警告。

```bash
cargo check --locked -p peerdesk-core -p peerdesk-e2e -p peerdesk-net --lib
cargo clippy --locked -p peerdesk-core -p peerdesk-e2e --lib --features "$features" --example desktop_metrics --example trace
cargo test --locked -p peerdesk-core -p peerdesk-e2e -p peerdesk-net --lib --features "$features" -- media:: probe_text:: office:: session::tests::scheduled
```

另外分开验证了核心库默认配置 889 项、开启三项调度特性 896 项，默认网络端办公表示 23 项、默认端到端会话 9 项。不同命令有重叠，不相加计数。原有的逐帧配对和调度审计 Python 单测各 5 项通过。仅验证上述范围。

```bash
cargo test --locked -p peerdesk-core --lib
cargo test --locked -p peerdesk-core --lib --features h264-plan-clock,h264-plan-repair,h264-plan-reserve
cargo test --locked -p peerdesk-net --lib office::
cargo test --locked -p peerdesk-e2e --lib -- session::tests::no_output_task session::tests::a_frame_completed session::tests::debug_decisions session::tests::quality_observes session::tests::completion_exactly session::tests::terminal_boundary session::tests::a_delayed_packet session::tests::encode_time_delays
python3 -B -m unittest discover -s scripts -p 'test_paired_frame_display.py'
python3 -B -m unittest discover -s scripts -p 'test_network_plan_audit.py'
```
