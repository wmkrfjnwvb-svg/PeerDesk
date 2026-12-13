# 同源细化时的补片开销

## 哪个前提已经失败

“只要新原片还在前进，就能推迟尾部补发”漏算了新输入。已有[报告覆盖实验](00-repair-coverage.md)和进度计时实验。同一帧的后续反馈有机会消除疑似丢包，但也可能丢失或迟到。关键帧、操作帧和可选的静止细化对下一帧的阻塞都不同。

- [d003e79](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/d003e79) 仅在接收侧使用 H.264 同源提示、逐包报告和进度时执行。完整连续前缀改为自最后一片新原片起算原有 10 ms，重复原片不能延时。有中间缺口、已到校验片与整帧缺失都沿用原计时。反馈格式不变。
- [七场](evidence/2026-12-13/refine-cost/prefix-ms7.csv)对主版退 34 项，对冻结退 49 项。[77 段](evidence/2026-12-13/refine-cost/prefix-idle.csv)中 31 段低于 500 ms，对主版新过 15、新失 1。静态八场交网从 13,444,539 降至 12,849,324 B，对主版退 13 项。六场延时观察退 12 项，另缺 1 项。
- 同一条先静止再降带宽的链路，两组都开同源。切窗最长等待从 622 ms 延长至 725 ms，均冻结一次，结束 41.7 dB。单测原有 1 s 断言通过仍须拒绝。原有流量和恢复时间都计入判断。

## 再试之前先分清责任

一次补发有五个参与者。采集端报告新输入。编码器给出帧体，同源判定只证明输入相同。发送端分片并安排冗余，节奏器交网。接收端报告部分重组进度与缺片。接收端没有发送端的细化预算，发送端也看不到未来抵达。接收时刻与显示评分只用于复盘。

下一项独立实验保留接收侧原计时。只在确定同源、无新输入、非关键的 H.264 增量上，核对本轮反馈的进度增量及请求是否构成完整后缀。统计原片、校验与已经获准的补片，若下一片会超出这一步链路服务量，在本轮让出。中间缺片、进度停滞、超过窗口或新输入都应走原规则。不能仅凭进度数字当作分片号，也不能假定下一份反馈必到。这一方案仍需实际重放验证。

## 发送端核算后仍有损失

[0488209](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/0488209) 使用独立开关 `h264-refine-repair`。仅限同源提示、逐包报告与进度已启用的 H.264。原有反馈格式和接收时机不变。错记为“刚发过”的三次预算暂缓已单独计数。核心库 634 项通过，两条带宽突降测试通过。

- 对主版的 77 段新增 14、丢失 5，合计 26。严格退化对主版 51 项，对冻结 67 项。静态八场仍零退化，六场延长观察仍退 11 项、缺 1 项。带宽突降切窗最长等待 622 ms。接收侧实验丢掉的原达标段是 02651 / 9 第 7 段，主版 307 ms。
- 02605 / 1 在 7,526,713 µs 收到第 206 号反馈。第 85 帧原计划再发第 9 片，余额 121 B，本轮让出。第 86 帧补发从 13,979 降至 2,039 B。第 87 帧的确认从 7,987,769 提前至 7,946,637 µs。下一拍 7,966,587 开始了一次 16,118 B 的细化。7,999,920 的首个拖动不能立即开编，8,199,918 才开编，8,259,878 首次实显。对照在 8,035,813 实显。拖动从零冻结变为一次。另一个视频阶段最长等待由 288 增至 335 ms。

## 两端分别减少补发后的共同反例

两次实验都有一个错误前提，省下来的补发字节能自动留给新输入。第 87 帧的发送方、接收方、节奏器、开编准入和采集端是五个独立参与者。接收方可以在全部补片离开链路之前发回确认，准入随之放行下一次细化，采集端的下一次变化此时仍不可知。不能用未来输入时间选帧，也不能推迟正常确认。

下一个对照只对连续的同源细化核算上一帧原片、校验、补片实际交网的总量。上述第 87 帧共 11,414 + 2,400 + 7,164 = 20,978 B，开编时估计 886,911 bps，需约 189 ms 的发送份额。首个获准的后继细化距离上一帧仅 166,665 µs。准入必须保留采集、丢失修复和尺寸变化这些不同的需求，不能先压成一个布尔值。只验证调度能否缩短等待，不推断网络真的还在排队。

## 发送与接收的因果顺序

```mermaid
sequenceDiagram
    participant I as 采集与准入
    participant S as 发送与补片
    participant P as 节奏器
    participant R as 重组与反馈
    I->>S: 发布同源增量并确认当前没有新变化
    S->>P: 提交原片和校验，预留数据报字节
    P->>R: 首片和后续原片实际交网
    R->>S: 同次反馈携带重组进度与缺片
    alt 完整尾片请求且进度前进且仍在单步期内
        S->>S: 先按原重传等待和轮额度核查
        alt 剩余额度够发这一片
            S->>P: 预留这一片并入队
        else 超出剩余额度
            S->>S: 记录 step_limit 与剩余数据报字节
        end
    else 进度停滞或信息不完整或中间有洞
        S->>P: 恢复普通补发路径
    end
    R->>S: 原有完整确认
    S->>I: 解除原有参考和在途等待
    I->>I: 检查下一次任务是输入还是补清晰
```

补片额度只约束不确定的尾部，不能保证所有帧都在 200 ms 内完成。原超时、排队和补发间隔继续生效。补发已获准也不代表已经发出。第 85 帧在 7,512,381 µs 已实显，7,546,466 µs 发送方才看到整帧确认。中间的 7,526,713 µs 不能用后来确认推断当时已收齐。

## 复核路径

- [接收侧突降](evidence/2026-12-13/refine-cost/prefix-drop-stats.csv)、[两场逐帧复核](evidence/2026-12-13/refine-cost/prefix-trace-static.csv)、[丢失的原达标段](evidence/2026-12-13/refine-cost/prefix-rx-lost-v1.csv)。最后一条秒级日志距离结束还有一段时间。帧数按最终逐帧表统计。
- [发送侧七场](evidence/2026-12-13/refine-cost/ledger-ms7.csv)、[静止恢复](evidence/2026-12-13/refine-cost/ledger-idle.csv)、[首个分歧](evidence/2026-12-13/refine-cost/ledger/334295797c62705b/debug.csv.gz)和[拖动前后的准入](evidence/2026-12-13/refine-cost/ledger/334295797c62705b/opportunities.csv.gz)。拆开补片原因后复跑，7 场除 wall_ms 外每一列一致，两个世界的逐帧、排队、反馈、开编机会表逐字节一致。

按[七场命令](00-h264-refine-cost.md#独立试编和重放)设置相同世界列表。接收版在 d003e79 使用 `h264-prefix-receive`，发送版在 0488209 使用 `h264-refine-repair`，分别取代该命令中的 `h264-refine-model`。两版都不打开额外成本估算。对照去掉功能开关，保留 `--temporal`。在实验代码分支复验带宽突降。

```bash
cargo test --release --locked -p peerdesk-e2e --test e2e -- --test-threads 1 --nocapture h264_idle_drop_after
cargo test --release --locked -p peerdesk-e2e --features h264-refine-repair --test e2e -- --test-threads 1 --nocapture h264_idle_drop_after
```

在 lab 分支重算两端严格比较。对照未通过时比较器应返回非零。

```bash
d=docs/roadmap/evidence/2026-12-13/refine-cost
for group in prefix ledger
do
    for control in frozen v1
    do
        python3 -IB scripts/paired-compare.py "$d/$control-ms7.csv" "$d/$group-ms7.csv" --strict
    done
done
gzip -dc "$d/ledger/334295797c62705b/debug.csv.gz" | grep '^7526713,retry,206,85,'
```

## 第一次复验发送间隔

[2023a9a](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/2023a9a) 按同源增量的真实交网量限制下一步，时钟从第一片实际交网开始。原片、校验和补片按完整数据报计费，不把还在队列里的包当成链路已服务的字节。准入保留输入类型，操作、尺寸变化与异步修复直通。额外等待只记录在 `refine_service`，不改变编码忙、帧率、节奏器和拥塞原因。资格计算不读实际桌面将要发生的动作。

|开关|对主版退化|对冻结退化|低于 500 ms|对主版新增 / 丢失|静态八场退化 / 缺失|
|---|---:|---:|---:|---:|---:|
|无|0|67|17|0 / 0|0 / 0|
|仅补片额度|51|67|26|14 / 5|0 / 0|
|[仅间隔](evidence/2026-12-13/refine-cost/cadence-only-ms7.csv)|63|74|13|9 / 13|28 / 1|
|[两项同时](evidence/2026-12-13/refine-cost/cadence-pair-ms7.csv)|56|65|23|15 / 9|28 / 1|

无开关列采用 7dc5c01 的七场。7c224fe 全表仅 wall_ms 不同。两个新组合在 02605 / 1 拖动时都没有冻结，但全过程已有更早的分歧。两项组合拖动最长等待 62 ms，切窗新增一次冻结，视频仍有一次，整场最长 215 ms。两种组合对原静态八场的交网均从 13,444,539 降至 10,609,917 B，08923 却再也没有达到 36 dB。保留这条 10 秒原始反例。

### 另一个共同前提的失败

两次加间隔都假定下一步开始编码就会立即把新原片发到链路。采集端、编码工人、发送端准入、节奏器和接收端是五个独立参与者。只有同步瞬时编码的仿真近似成立。异步编码完成前没有原片可交，等待发送份额用完再提交编码会重复等待。

08923 的[原会话](evidence/2026-12-13/refine-cost/08923/scale1/frames.csv.gz)与[间隔实验](evidence/2026-12-13/refine-cost/08923/cadence-only1/frames.csv.gz)前三帧的开始及实际交网相同。第 3 帧在 933,324 µs 开始，1,197,474 µs 完成，311 B 原片加 317 B 校验，在 1,050,000 bps 下需要 4,785 µs。1,199,988 µs 时余 2,271 µs，原本可开编，第 4 帧却等到 1,233,321 µs 开始。它实际编码要 159,150 µs，仅作复核。此后 47 个时点因间隔被拦，最终 38.88 降至 34.21 dB。不能根据未来工作量判定是否开编。

另查同步后端时发现，丢帧通知直接送到了编码器，下一拍只要求再交图。分离后端的丢帧列表此时为空。有效丢帧应立即清除旧的细化用途。[c3ee19f](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/c3ee19f) 已补上该边界，组合核心 637 项通过。另一个测试保留 02605 / 1 第 87 帧字节量的原始边界，166,665 µs 时余 22,559 µs，到 189,224 µs 归零。

## 让下一步编码和前一步发送重叠

[1234c5f](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/1234c5f) 在同组已结束的增量编码中取最短忙时，抵扣尚未用完的发送时间。只改变下一次可选细化的准入，不能移动之前的交网时刻，不能用关键帧的耗时预测增量。没有历史、历史出现零耗时或刚切换参考组时都不能提前。原先参考修复另用前一组的增量记录，此处不更改它。组合核心 638 项通过。

```mermaid
flowchart TD
  A["采集、编码请求、判丢和尺寸请求"] --> B{"纯静止增量且上一帧已证明同源"}
  B -- 否 --> O["原有编码忙、帧率、在途和排队约束"]
  B -- 是 --> C["同一帧已交网数据报总字节 × 8 ÷ 开编时链路估计"]
  C --> D["扣掉首片交网至今经过的时间"]
  E["本参考组已完成的最快增量编码耗时"] --> F["再扣估计可重叠时间，下界为零"]
  D --> F
  F --> G["记录独立剩余量，接受原有约束"]
  G --> H{"原有约束允许开编"}
  H -- 否 --> J["保留原阻塞原因"]
  H -- 是 --> K{"仍有剩余"}
  K -- 是 --> L["只记本次细化等待"]
  K -- 否 --> M["开编"]
```

- 08923 的 [47 个有效阻塞点](evidence/2026-12-13/refine-cost/08923/cadence-only1/response.csv)全部消失。[重叠版](evidence/2026-12-13/refine-cost/08923/cadence-overlap1/fingerprints.txt)与[原版](evidence/2026-12-13/refine-cost/08923/scale1/fingerprints.txt)的逐帧、节奏器出队、到达、反馈、准入与阶段末表逐字节相同。调试日志多两行独立剩余量，但实际阻塞分别是编码忙、在途。首显仍为 209,045 µs，36 和 38 dB 分别在 5,786,752 和 5,943,492 µs，仍未满足 3 秒目标。
- [同步修复后只加间隔](evidence/2026-12-13/refine-cost/cadence-only-fixed-ms7.csv)、[修复后组合](evidence/2026-12-13/refine-cost/cadence-pair-fixed-ms7.csv)与各自修复前的 7 场仅 wall_ms 不同。[允许重叠的七场](evidence/2026-12-13/refine-cost/cadence-overlap-ms7.csv)对修复后组合版也仅有机器耗时变化。没有因此改善无耗时的同步仿真。
- 静态八场原有七个回落均未再出现，八个结束画面都清晰。对主版仍退 20 项。六场延长观察有 56 个中途被下一版本接替的源版本，12 个清晰结束，记录 0 次清晰后回落。阶段比较退 36 项、缺 6 项，冻结合计 11 次。拒绝合入。两条降速切窗测试均通过。
- [新输入回放](../../scripts/service_replay.py)按阶段内第一次真实变化匹配其后采集且在本阶段内实显的图。按实际显示时刻排序。无变化或无画面保留 NA。首次达标只与该帧采集源比较，不能代替阶段末与最新源的比较。[02605 原版](evidence/2026-12-13/refine-cost/02605/idle-cohort1/response.csv)第 6 段拖动首次响应 35,893 µs，[补片版](evidence/2026-12-13/refine-cost/02605/step-ledger2/response.csv)为 259,958 µs，[组合版](evidence/2026-12-13/refine-cost/02605/cadence-pair1/response.csv)为 62,098 µs。

从 lab 分支复核。

```bash
d=docs/roadmap/evidence/2026-12-13/refine-cost
python3 -IB -m unittest discover -s scripts -p test_service_replay.py
for folder in "$d"/02605/* "$d"/08923/*
do
    python3 -IB scripts/service_replay.py "$folder" | cmp - "$folder/response.csv"
done
```

在 c3ee19f 用 `h264-refine-cadence` 单独测间隔，用 `h264-refine-cadence,h264-refine-repair` 测组合。1234c5f 使用相同组合。七场沿用上节的选取方式。静态反例运行如下。

```bash
world=crates/e2e/bench/mmsys-startup/observations/replay-4fc78650/drops/427b0e6a4249c398.world
cargo run --release --locked -p peerdesk-e2e --features h264-refine-cadence,h264-refine-repair --example trace -- --temporal --departures --encode "$world" /tmp/08923
```
