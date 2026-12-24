# 统一网络调度 P0 续做指南 · 2026-12-24

当前分支 `perf/unified-network-planner`。以 `bfd3b88d` 为第一阶段对照。用户因额度要求先交接，本次保存了未完成的试验代码。**保持策略默认关闭。** 不要把第 4 轮小样本结果当作当前提交的验收结果。

## 从哪里继续

1. 本次已修正 `delta.rs` 写背景补丁后的借用冲突，以下特性组合的两个仿真示例已编译通过，有未使用代码警告。已核对 98 个输入摘要，并用仓内脚本重算第 4 轮已有的 10 场记录，逐字段一致。尚未跑当前代码的行为回放、默认配置检查、单测及 Clippy。
2. 先核对 `off` 与 [baseline.csv](evidence/baseline.csv) 的 `world_hash`、`frames_sha`、`phases_sha`。不一致时先查默认路径、编码库和工具链差异。复测 `clock,repair` 的 [10 场](evidence/t4-guard.csv)。
3. 接着做第 5 轮的 6 场动画。逐个尝试 `paired,tail,progress,budget,exposed`、`paired,tail,budget,exposed`、`paired,tail,progress,budget,exposed,detail`，每组独立目录。出现退步就从第一次分歧查起，对齐源变化、采集、编码字节与 QP、在途、补发和实显帧。优先查最后一次静态补清是否挤占前台，以及提前发出首个运动帧是否导致后续画质下降。
4. 小样本无退步后扩大到 48 场动画，再到本目录 98 场。逐场检查同源同次实显画质、遗漏、清晰恢复、冻结、最长间隔、逐次等待和尾延迟。W18 还须通过仓内原始精度门限。不要用平均收益抵消局部退步。正式接入前补默认配置和各特性组合测试，核实正式调度的唤醒及反馈与仿真一致。

## 证据与回退原因

[第一阶段](../unified-network-planner.md)与分支起点 `049576cd` 的 98 场输出一致。3,152 次源变化，48 次冻结，其中动画占 35 次。W18 实显亮度 PSNR P10 为 43.093155 dB，源变化到显示 P95 为 42.635 ms，零冻结。另 97 场合并 P95 为 254.954 ms。75 ms 是真机操作目标，回放未覆盖真实输入到屏幕刷新全程。

动画场景单向基础时延 90 ms。35 次冻结都伴随变化前的第 31 帧静态补清，33 次在变化后 99.999 ms 才采到首个能覆盖变化的画面，另 2 次为 66.666 ms。[逐场数据](evidence/onsets.txt)依次为场名、冻结数、上一源最后显示相对变化时间、覆盖新源的显示和采集相对时间（均为微秒）、覆盖源编号和亮度 PSNR。以 motion-00668 为例，静态帧报价 2,431 B，实际 28,195 B。前台到来时本机队列即使排空，在途和参考依赖仍会挡住开编。仅凭相关性无法认定取消补清就能保画质。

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

在仓库根目录使用 Bash、Python 3.10+ 和项目 Rust 工具链。97 个仿真输入随分支保存，W18 复用仓内固定输入。每次运行生成独立目录，保留 manifest、逐帧和逐阶段 CSV。历史表格只用于比对，不能替代 `--before` 所需的逐帧数据。

```bash
r=docs/research/network-planner-p0
features=h264-batch-confidence,h264-link-service,h264-stationary-band,h264-recovery-preview,h264-scroll-strip,h264-plan-clock,h264-plan-reserve,h264-plan-repair
cargo build --locked -p peerdesk-e2e --features "$features" --example desktop_metrics --example trace
bin="${CARGO_TARGET_DIR:-target}/debug/examples/desktop_metrics"
out=$(mktemp -d)
echo "$out"
cases=(motion-00668 motion-01662 motion-01623 motion-00658 motion-00966 motion-00662)
guard=(cliff-typing-{147,148,150,153,155} cliff-scrolling-150 gap-00069-1-100-200 motion-00668 motion-01662 mixed-switch-00853-85-typing)
PEERDESK_SIM_PLANNER=off python3 -B "$r/replay.py" "$bin" "$out/off" --cases W18 "${guard[@]}" "${cases[@]}"
PEERDESK_SIM_PLANNER=clock,repair python3 -B "$r/replay.py" "$bin" "$out/guard" --before "$out/off" --cases "${guard[@]}"
mode=paired,tail,progress,budget,exposed
PEERDESK_SIM_PLANNER="$mode" python3 -B "$r/replay.py" "$bin" "$out/$mode" --before "$out/off" --cases "${cases[@]}"
```

`--cases` 换成 `--suite focus` 可跑 98 场，先对 off 扩充同一批输入。退出码 2 时检查 `comparison.csv` 的 `issues` 和 W18。历史 t2、t3、t4 为不同迭代，开关同名也不保证和当前代码相同。原工作机的详细记录在 `/workspace/network-planner-049576cd/after` 和 `/workspace/unified-p0-bfd3b88d`，复现不依赖这些目录。
