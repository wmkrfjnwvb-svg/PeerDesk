# 第 9 轮 · H.264 仿真逐场对照

从 `perf/unified-network-planner@9579674` 继续。先按[第 6 轮固定组](README.md)复查第一次分歧，再按下文扩展到其他网络。实时 QUIC 的操作指标和 219 ms 旧日志另见[编码线程复查](worker.md)。

## 桌面全量结果

全组按原清单统计 5,527 条，去重后为 5,517 个世界。10 条重复输入在各自程序上的逐帧和阶段输出摘要均与对应原项一致。主表每场只计一对，慢解码链路的三对额外复查另列。

| 统计范围 | 场数 | 两表完全相同 | 冻结次数 | 变化等待 P50 ms | 变化等待 P95 ms | 超过 200 ms 的变化 | 未交付变化 |
|---|---:|---:|---:|---:|---:|---:|---:|
| 全部记录 | 5,527 | 5,468 | 4,464 → 4,419 | 57.807 → 57.807 | 287.446 → 287.359 | 33,172 → 33,082 | 1,319 → 1,319 |
| 去重世界 | 5,517 | 5,458 | 4,464 → 4,419 | 57.804 → 57.804 | 287.453 → 287.362 | 33,172 → 33,082 | 1,319 → 1,319 |
| 固定组 | 98 | 39 | 48 → 3 | 30.227 → 30.227 | 176.477 → 152.917 | 107 → 17 | 0 → 0 |
| A3 | 430 | 430 | 4,035 → 4,035 | 68.105 → 68.105 | 403.189 → 403.189 | 28,771 → 28,771 | 914 → 914 |
| 分辨率和帧率矩阵 | 104 | 104 | 26 → 26 | 22.687 → 22.687 | 75.540 → 75.540 | 584 → 584 | 160 → 160 |
| 微软轨迹 | 144 | 144 | 264 → 264 | 44.496 → 44.496 | 138.026 → 138.026 | 1,312 → 1,312 | 0 → 0 |
| 办公 | 20 | 20 | 84 → 84 | 96.334 → 96.334 | 1845.362 → 1845.362 | 2,034 → 2,034 | 76 → 76 |
| 高帧率运动 | 35 | 35 | 6 → 6 | 27.863 → 27.863 | 96.294 → 96.294 | 362 → 362 | 169 → 169 |

全组有 59 条记录改变，其中固定组内 59 条、其余 0 条。367,420 次变化中，254 次提前、0 次变晚、0 次从交付变为未交付。主表有 0 场触发比较门槛。两侧发送总字节 5,189,568,456 → 5,186,690,913。此前已存在的无图、未交付、冻结和默认测试失败都不因对照持平而消失。

配对 430,474 幅有可见时长的采集，595 幅提前、851 幅更清晰、0 幅变晚、0 幅画质降低、0 幅遗漏，另新增 56 幅。按亮度 PSNR 验证，未测实际显示器刷新。

下一步优先复查 A3 的 fiber-ocean 和 relay-ocean。先拆首个跨越冻结线的采集、发包、确认与解码时刻，区分传播下限和可避免的等候，再考虑调度。低 RTT 操作仍需双机逐轮验收。

[组别与去重统计](evidence/t9-suite.csv) · [基线指标](evidence/t9-baseline.csv.gz) · [配对结果](evidence/t9-paired.csv.gz)。两个压缩表各含 5,526 条，按 group 和 case 关联。布里斯班另列[基线](evidence/t9-by-sa/baseline.csv)和[候选配对](evidence/t9-by-sa/paired.csv)，遵循 [CC BY-SA 4.0](evidence/t9-by-sa/NOTICE.md)。微软轨迹来自 Khairy 等的 Microsoft MMSys 2024 Bandwidth Estimation Challenge，[CC BY 4.0](../../../crates/e2e/traces/mmsys24/README.md)。其他原始输入的作者、许可和转换记录见[历史输入说明](../data/survey-2026-12-16/README.md#署名)。

## 输入清单

每项都在发送端独立运行完整编码、分片、纠错、排队、丢包和接收端解码。保留世界的原始种子、编解码时钟、网络和分辨率。具体到一次输入的等待包含应用到下一次采集的时间，离散桌面回放从源变化起算。后者没有测量操作上行或屏幕刷新。

| 输入 | 条数 | 来源 |
|---|---:|---|
| 历史桌面摸排 | 4,840 | [公开输入及许可](../data/survey-2026-12-16/README.md)，含 4,016 个去重启动窗口、662 个外部与合成链路、20 个办公、35 个运动、104 个矩阵、3 个 RDP。矩阵含 4K 和高帧率。|
| A3 | 430 | [清单](../data/a3-population-2026-11-29.md) `f4715d52504e37a7` 的 94 组，使用原有 AQM 与种子 |
| 微软 ms144 | 144 | 12 条轨迹，每条 12 种子 |
| 统一调度固定组 | 98 | [逐场输入](pairs.csv)，包括 W18、48 场动画、操作、混合、切换和留出组 |
| 其余可复建输入 | 15 | 用户启动 4、5G 抖动 4、启动样例 1、历史掉帧 6 |

一共 5,527 条。不同清单可能包含同一世界，按 `world_hash` 另列去重结果，并检查别名的输出是否一致。旧交接提及的 5,173 场没有独立的逐项清单，无法证明两套集合相同。历史摸排只用于核对输入身份，不把旧版测量当成本轮对照。

## 复现

在仓库根目录运行。两个程序使用同一组构建选项。基线为第 6 轮已存档的 desktop_metrics，SHA-256 为 `cf200285591fdb07072375acaa47aae37bab3b973c11097d06a4920f64c707e9`，候选为本轮调度代码 `ecc4bd4`，SHA-256 为 `48929d424eab69440a8dbf2bd93eaae7ec882c6921cf6f26bfab7be39bac7b1b`。保留各自的可执行文件和输出目录。也可以在同一个候选程序上回放 `off`，另查关闭策略的等价性。需要 Linux x86-64 的 Rust 工具链和仓库的 H.264 构建依赖。以下命令假设设置了 `PATH`，并能从本地 Git 历史读取旧输入。

```bash
set -eu
r=docs/research/network-planner-p0
j=$(mktemp -d)
echo "$j"
old=crates/e2e/bench/mmsys-startup/observations/replay-4fc78650
mkdir "$j/history"
git archive bfd3b88de7979e52d1f2955fef288b68845842d3 "$old" | tar -x -C "$j/history"
python3 -I scripts/mmsys_suite.py "$j/survey/suite"
python3 -I scripts/mmsys_start400.py "$j/survey/start400"
python3 -I - "$j" "$old" <<'PY'
import importlib.util, sys
from pathlib import Path
root = Path(sys.argv[1])
spec = importlib.util.spec_from_file_location("survey", "docs/research/data/survey-2026-12-16/survey.py")
survey = importlib.util.module_from_spec(spec)
spec.loader.exec_module(survey)
survey.OLD = root / "history" / sys.argv[2]
for lane in ("extra", "ext", "matrix", "rdp"):
    survey.generate(root / "survey" / (lane + "-full"), lane)
PY
export CARGO_PROFILE_DEV_OPT_LEVEL=2 CARGO_PROFILE_DEV_DEBUG=0
features=h264-batch-confidence,h264-link-service,h264-stationary-band,h264-recovery-preview,h264-scroll-strip,h264-plan-clock,h264-plan-reserve,h264-plan-repair
git worktree add --detach "$j/base-src" 192db2c
export CARGO_TARGET_DIR="$j/build"
cargo build --locked --manifest-path "$j/base-src/Cargo.toml" -p peerdesk-e2e --features "$features" --example desktop_metrics
cp "$j/build/debug/examples/desktop_metrics" "$j/off"
cargo build --locked -p peerdesk-e2e --features "$features" --example desktop_metrics --example population
cp "$j/build/debug/examples/desktop_metrics" "$j/trial"
"$j/build/debug/examples/population" --out "$j/population"
suite=(--history "$j/history" --population "$j/population" --jobs 4 --shuffle)
python3 -B "$r/replay_suite.py" "$j/survey" "$j/base" "${suite[@]}" --binary "$j/off" --policy off
policy=scroll,anticipate,next,small-tail,bridge
python3 -B "$r/replay_suite.py" "$j/survey" "$j/candidate" "${suite[@]}" --binary "$j/trial" --policy "$policy" --before "$j/base"
python3 -B "$r/suite_summary.py" "$j/base" "$j/candidate" "$j/summary.csv"
```

可用 `--groups p0-motion p0-operations` 先跑小组。省略 `--binary` 仅复核已有文件，`--partial` 只核已完成项。每个目录的 manifest 记录二进制、策略、同源模式、输入和两份原始 CSV 的摘要，续跑前重新核对。程序为每次运行创建单独临时目录，避免中断时留下的空明细文件阻止重新创建。不要让多个运行器写入同一场次。原始目录包含派生数据，使用和分发时遵守各输入的[出处与许可](../../../crates/e2e/traces/measurements/README.md)。

## 验收口径

- 逐场比较首图、首张当前清晰画面、各阶段画质、清晰后回糊、冻结、停手恢复和每次变化的交付。额外按采集时刻和采集源匹配所有有可见时长的画面，检查送晚、降质、漏显。变化提前和新增呈现都不能抵消退步。
- P50、P95、P99 从已交付的原始变化等待合并后取最近秩，排除首次画面。另报首图、未交付和无画面场数。相邻输入可能共用同一次呈现。超过 200 ms 的变化和冻结是两个统计量，不能互换。冻结按原有阶段计数。
- 仿真允许两次呈现相隔不到一次屏幕刷新。动画组有 90 ms 基础单向时延，部分跨洋链路单向已超过 200 ms。所有原始等待保留完整传输时间。

## 先定位，再扩大

初始策略仅在前台输入已经排队时处理补清尾片。对照动画 00966 的编码、反馈和实际发包，发现输入到达之前就已批准重传。等到输入通知时，排队的冗余已经占去下一帧的机会。03513 则在下一幅静态补清尚未启动时就出现这一分歧。

1. 在 RS 纠错已经覆盖、确认前沿持续推进、只缺连续尾部时，允许把这一轮补发延至下一次反馈。要求当前确实有待做的补清，最近两次连续补清各自实际耗时均在 1 至 20,000 µs。用本地已完成任务、在途数据和当前反馈作判断，不读未来输入。若有新丢包、内洞或进度停止，沿用原修复时限。已经批准的发送不会被取消。
2. `anticipate` 处理下一幅补清还在发送的情形。`next` 处理已经交完且原片本身不超过半窗、加上冗余才超过半窗的情形，另要求实际发送耗时加一帧间隔已达 75 ms。只对真正让位的帧采用渐进补清，前半秒限制文字和背景占用，随后恢复常规预算。
3. `small-tail` 在普通修复预算内保护静止后第一幅前台帧的小尾片。typing-153 和 155 的首动等待各从 322.712 降到 212.566 ms。两次仍超过冻结线。每场增加 1,317 B，保留发送代价。
4. `bridge` 使用单片滚动增量本来已有的填充区写入 8 B 标记和底图编号。当丢失的是静态补清而显示端仍持有补清前的同源画面时，先用收到的实际位移和露出区显示。要求 H.264、非关键帧、尺寸相同、底图与引用编号相邻且原片完整。后续只接紧邻增量。迟到的参考仍交给正常解码链，不覆盖更近的显示。gap-00069-1-100-300 的 P95 从 346.399 降到 213.067 ms，发送字节未增加。

滚动表示仅在双方启用的时序 H.264 仿真、编码时钟非零且解码时钟为零时可用。这里的零时钟表示不额外模拟耗时，照常运行实际软件编解码。所有策略默认关闭。产品端还需要能力协商、实际刷新计时和双方退回旧协议的验证。

### 被拒绝的方案

- 00966 第一次尝试把首动提早，但漏掉画面。只改影子编码预算又使第 55 幅从 40.522004 降到 40.450914 dB。固定放宽补清还让第 41、44 幅晚到。沿着实际让位的帧号控制补清节奏后，00966 和相邻 00668 均通过。
- 早期策略在 98 场通过，另抽查 202 场时有 68 场退步。首例 `extra/76610f45be90d760` 在 7,953,370 µs 漏掉第 38 帧第 2–5 片的补发批准。之前两幅补清已各用 139,950 和 162,300 µs，根本不需要提前让位。等输入再撤销重发的试验也无法解决 03513。加入实际补清耗时与积压条件后，70 个问题样本和相邻对照都恢复为原始输出。
- scrolling-150 只显示首片可把最长等待从 347.381 降到 141.169 ms，但阶段末画质从 14.10180 降到 14.09799 dB。额外校验让第 34 幅迟到 568 µs，合计 11 幅迟到。改用不同纠错分组仍有 4 至 6 幅迟到。均撤回。最终该场与基线一致。

## 固定 98 场

| 指标 | 关闭策略 | 本轮候选 |
|---|---:|---:|
| 动画 48 场冻结 | 35 | 0 |
| 操作 23 场冻结 | 10 | 0 |
| 留出组 12 场冻结 | 3 | 3 |
| 全部 98 场冻结 | 48 | 3 |
| 动画 288 次变化 P50 | 146.936 ms | 135.538 ms |
| 动画 288 次变化 P95 | 246.955 ms | 187.913 ms |
| 全部发送字节 | 81,535,585 | 78,658,042 |

[逐场](evidence/t9-focus.csv)共 254 次变化提前，没有变晚或漏显。相对上轮单独启用 `scroll` 的版本，26 场输出改变，另有 56 次变化和 50 幅画面提前，没有新增退步。动画的 288 次变化中 210 次提前，[2,264 幅原有采集](evidence/t9-focus-captures.csv)中 587 幅提前、494 幅更清晰，零变晚、丢失或降低。34 幅独立预览中 19 幅可见不足一个 60 Hz 刷新周期，真机上可能被合成器合并。

W18 的逐帧输出保持不变。共 2,434 次变化全部交付，P95 / P99 为 42.635 / 51.382 ms，峰值 167.814 ms，冻结 0 次。实显亮度 PSNR P10 / 中位数为 43.093155 / 47.328292 dB。

## 额外复查

### A3 的 430 个世界

两侧阶段表和逐帧表的摘要全部一致。206,830 次变化中交付 205,916 次，未交付 914 次，覆盖 194,311 幅实显采集。冻结 4,035 次，合并后变化 P50 / P95 仍为 68.105 / 403.189 ms。这里的 430 场起初就没有额外的编码时钟。不能将不变解读为滚动优化在这些网络中有效。唯一无图的 `380cecc2c138e586` 在整段 33 秒内接收端下行出口的每秒容量均为 0，该场的 481 次变化全数计入未交付。

### 慢速软件解码换窗

[原始场景](../../../crates/e2e/bench/user-startup-2026-12-10/README.md) `cd192d2ff9fc7564` 设置了非零的解码服务时钟。最初统一传入 `--temporal` 在 `session.rs` 被拒绝，同源对照要求同步解码。运行器改为对非零解码时钟保留原生异步路径，两侧都关闭同源对照。其余任务仍开同源对照。分别见 `wall-decode` 和 `synchronous` 两行。

解码服务时间取 50,013 µs 和本机实测墙钟耗时中的较大值。在其他仿真同时运行时，第二幅在两侧分别于 889.663 和 690.028 ms 显示，单独改成候选程序关策略又得到 810.232 ms。单次差异不能作为收益。

暂停其他计算后以 A/B、B/A 交替做[四对独立复查](evidence/t9-slow.csv)，主表采用第一对，后面三对均保留。各次首图均在 256.907 ms 显示，换窗等待 525.159 ms，冻结 1 次。第 1、3 对逐字一致。第 2、4 对仅第二幅各提前 35.832 和 43.441 ms，第三幅仍于 1,180.401 ms 显示。因此两对的最长显示间隔分别从 468.953、476.562 上升到 490.373 ms。没有画面变晚、丢失或降质，但这两对未通过最长间隔检查。该场未通过稳定性验收。

首个差异应从 `decode_clock.rs` 的 `wall_us` 和 `charged_us` 查起。后续用独立机器双侧记录每一帧的入队、开解、解码线程 CPU、墙钟时间和送显时间，保留实测下界。不要通过强行固定解码时间或延后第二幅来缩短显示间隔。

## 代码验证与默认测试

- 开调度特性的 core 库 904 项通过，e2e 库 152 项通过、3 项忽略。格式检查和带特性的仿真示例 Clippy 成功，net 有 19 条原有未使用警告。运行器的 5 个恢复和时钟测试通过。网络审核、逐帧配对、桌面比较、画质脚本分别通过 5、5、26、15 项。画质脚本的历史输入从前述 Git 存档复建。
- 默认 `cargo test --locked -p peerdesk-e2e --no-fail-fast` 初次通过 160 项、失败 5 项、忽略 12 项。`temporal_motion` 的失败由稀疏检出未包含 `789fd8dc365c15de.world` 引起，从当前提交恢复该文件并与历史副本逐字核对后，原程序重跑通过。因此合计 161 项通过、4 项失败、12 项忽略。
- 将接手前的 `9579674` 从 Git 导出到独立源码和构建目录，使用相同工具链、test 配置和输入复测其余失败项。4 项失败完全复现，[15 条仿真指纹](evidence/t9-integration.csv)全部匹配。未修改门槛或回写基准。
- 本轮 test 构建使用优化级别 2，保留调试断言。补跑后有 205 条结果。仓库的 [release 指纹脚本](../../../scripts/e2e-fingerprints.sh)使用不同的输入集合和参数，例如 bandwidth-steps 是 1280×720，test 是 480×272。微软轨迹每条种子数为 12 与 3。没有通过 221 条 release 指纹验收。

| 未通过的默认测试 | 接手前与当前结果 |
|---|---|
| `periodic_probes_climb_during_a_minute_of_light_activity` | 起步后 12,964 kbps，探测 0 轮 |
| `microsoft_traces_do_not_regress` | ms-02560 最慢首帧 38.11 ms，门槛 35.00 ms |
| `zero_time_wan_clears_within_500ms_after_first_picture` | 94.244 ms 出首图，模糊期 1,043.929 ms |
| `slow_software_wan_clears_within_500ms_after_first_picture` | 206.894 ms 出首图，模糊期 2,360.184 ms |

同一工作区原始材料在 `/workspace/p3`，包括 `archive`、`final31`、`slow`、`golden31.log`、`golden31-temporal.log`、`basetest8-build.log` 和 `ref8-*`。最初共用 target 的一次对照由 Cargo 直接复用了当前程序，已排除。独立目录名为 `old8` 和 `old8-target`。以上四项只能确认在接手时已经存在，仍需分别定位首个失败版本。

## 多流仿真与网络抽样

单独运行 [RFC 8867 场景定义](../../../crates/e2e/src/rfc8867.rs)第 5.1 至 5.8 节的 15 个变体，以及 `pd-video-call` 窄上行加视频通话。保留完整时长，640×360，使用种子 1。原计划的 3 种子试跑只完成部分，未纳入结果。每组在相同种子下各跑一次关闭策略的对照和一次开策略的候选。按组检查报告，去掉含主机运行耗时的标题后，9 组 16 项的报告正文均逐字一致。这里的比较精度以报告输出为准。多流的普通视频路径没有激活同源滚动表示，不能从这组得出交互延迟改善的结论。

[对照报告](evidence/t9-rfc-base.md.gz) · [候选报告](evidence/t9-rfc-trial.md.gz) · [各场所属组及报告正文摘要](evidence/t9-rfc.csv)

两份 RFC 程序为工作区内的 `/workspace/p3/bin/rfc8867` 和 `/workspace/p3/bin/rfc31`，SHA-256 分别为 `540cd00cf4b42c876c627861c883a1185f00b16fa310468375a85f8dda5fd6da` 和 `2788b93374504d18b533273ddc88798b8d6eb903adfcd9628910fc6de8475acb`。同样检查 `nettype_check` 的网络类型抽样，输出一致。独立对照与候选的二进制分别传入以下循环，复用上文的策略设置。用同一版参数复现可以在同一个构建上切换开关。

```bash
cargo build --locked -p peerdesk-e2e --features "$features" --example rfc8867 --example nettype_check
for group in 5.1 5.2 5.3 5.4 5.5 5.6 5.7 5.8 pd-video-call; do
  for side in base trial; do
    mode=off
    if [[ "$side" == trial ]]; then mode="$policy"; fi
    PEERDESK_SIM_PLANNER="$mode" "$CARGO_TARGET_DIR/debug/examples/rfc8867" \
      --only "$group" --seeds 1 --jobs 1 --out "$j/$group-$side.md"
  done
  diff <(tail -n +2 "$j/$group-base.md") <(tail -n +2 "$j/$group-trial.md")
done
```
