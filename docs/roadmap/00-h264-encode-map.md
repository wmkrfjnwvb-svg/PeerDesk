# 软件 H.264 从参考帧到逐帧 QP

基准 `19f5feb`。只看默认 RGB → I420 → OpenH264。真机先确认日志写着“软件编码”，[E2E 的普通 H.264](../../crates/e2e/src/lib.rs#L313-L328) 已指定软件路径。[发送端](00-network-control.md)决定何时开工并给出预算，以下从首个编码任务开始。各图的字母编号对应文末的日志索引。

## A　参考链断在哪里

```mermaid
flowchart TD
    A1["A1　收到结算反馈，逐个取出不大于 floor 的在途帧"] --> A2{"A2　32 位 delivered 中明确确认？"}
    A2 -->|是| A3["A3　无需修复"]
    A2 -->|否| A5["A5　MediaSender.lost，取消该帧阶段标识"]
    A4["A4　expire_unacked 按发布顺序取出已超时的队首"] --> A5
    A5 --> A6{"A6　该帧号 ≥ 最近发布的关键帧号？"}
    A6 -->|否| A3
    A6 -->|是| A7{"A7　编码器在发送端内？"}
    A7 -->|是| A8["A8　on_lost 置 force_key，记下原因"]
    A7 -->|否| A9["A9　写入 notes，下个任务带走 lost 列表"]
    A9 --> A10["A10　prepare 逐项通知"] --> A8
    A8 --> A11["A11　即使画面静止也请求编码，等下一次获准开工"]
```

- [acknowledge](../../crates/core/src/media.rs#L2080-L2089) 先转发反馈，再按 [confirms](../../crates/core/src/adaptive.rs#L31-L34) 结算。窗口外的老帧也缺少肯定证据。H.264 的 [on_feedback](../../crates/media/src/lib.rs#L2483-L2505) 为空，编码器没有按确认位图选择远端已知参考帧的接口。
- [expire_unacked](../../crates/core/src/media.rs#L1557-L1568) 的[超时](../../crates/core/src/media/flight.rs#L65-L105) 从最近收片进展或请求算起，都没有时用发布时间。单个分片丢失、收到重传请求均不能直接推出 A8。[lost](../../crates/core/src/media.rs#L1362-L1374) 在通知时过滤旧链。[prepare](../../crates/core/src/media.rs#L482-L497) 不再检查 `last_key`。异步编码途中排队的通知可能在新的关键帧发布后才生效。
- [finish_with_hint](../../crates/core/src/media.rs#L1636-L1664) 只按最终 `key` 填协议参考号。关键帧指向自己，其余指向上一个发布帧。分片后[更新](../../crates/core/src/media.rs#L1705-L1709) `last_frame` 和关键帧号。无输出时[提前返回](../../crates/core/src/media.rs#L1591-L1598)，下个任务可复用帧号。OpenH264 内部参考图像列表没有在这里导出。

## B　首图、尺寸变化与静止门槛

```mermaid
flowchart TD
    B1["B1　start_frame 绑定帧号、比例、窗口、预算和开编时间"] --> B2["B2　prepare 先通知丢帧和反馈，再设比例、窗口和时钟"]
    B2 --> B3{"B3　逻辑尺寸首次出现或改变、画面变化、force_key 三者有一？"}
    B3 -->|否| B4{"B4　静止计数加一，还要补且已停够？"}
    B4 -->|否| B5["B5　无输出，等待或已停止细化"]
    B4 -->|是| B7["B7　按需缩放，补齐偶数边长，转 I420"]
    B3 -->|是| B6["B6　若停过又变则标记 on_still，重置静止计数和起点"] --> B7
    B7 --> B8{"B8　软件后端没有这个偶数尺寸？"}
    B8 -->|是| B9["B9　fresh，重开 OpenH264"] --> BK["Key"]
    B8 -->|否| B10["B10　set_rates 只更新保存值"] --> B11{"B11　force_key？"}
    B11 -->|是| BK
    B11 -->|否| B12{"B12　changed？"}
    B12 -->|是| BC["Change"]
    B12 -->|否| BR["Refine"]
```

[首个任务](../../crates/core/src/media.rs#L1490-L1515) 的帧号从 1 起。H.264 [启用缩放策略](../../crates/core/src/media.rs#L717-L721)，[起始比例](../../crates/core/src/scale.rs#L23) 为宽、高各 500‰，先按比例缩小再适配窗口，1000‰ 时直接取原尺寸。[逻辑尺寸](../../crates/core/src/scale.rs#L315-L320) 写入帧头并用于估算像素量，和 [rgb_planes](../../crates/media/src/lib.rs#L1822-L1841) 交给后端的偶数尺寸可能不同。比例或窗口改变只先[登记原因](../../crates/media/src/lib.rs#L2511-L2536)，若尺寸未变，单凭登记不会强制出关键帧。

[encode_input](../../crates/media/src/lib.rs#L1868-L1897) 在 B3 对比上次出帧的逻辑尺寸，在 [B8](../../crates/media/src/lib.rs#L1972-L2026) 重新按软件后端尺寸判断 `fresh`。后端的 [reconfigure](../../crates/media/src/soft.rs#L138-L159) 会重开，单改码率不会。[stopped](../../crates/media/src/lib.rs#L2346-L2359) 用任务开编时间减静止起点，达到 200 ms 才补。缺时钟时用连续静止次数达到整数 `fps / 5`。丢参考强制恢复可以直接越过静止等待。

## C　给一次编码选择 QP

记普通预算为 T（字节），大帧额度为 K（字节），时限为 D（微秒）。QP 越大通常越模糊、码流越小。[办公策略](../../crates/core/src/policy.rs#L39-L45) 的 D 为 100,000，QP 上限 51。起始链路估计 1,000,000 bit/s，不能直接当作编码码率。帧表的 `rate_bps` 来自任务，软件先按 [encode_bps](../../crates/media/src/lib.rs#L2412-L2421) 夹在 64,000 和配置上限之间，缺值才用 T × 8 × fps。

```mermaid
flowchart TD
    C1{"C1　大帧时限 D 为零？"} -->|是| C2["C2　K 取 u64 最大值"]
    C1 -->|否| C3{"C3　码率证据已过期且不是 Refine？"}
    C3 -->|是| C4["C4　K 取 T"]
    C3 -->|否| C5["C5　K 取编码码率 × D ÷ 8000000"]
    C2 --> C6{"C6　帧种类"}
    C4 --> C6
    C5 --> C6
    C6 -->|Key| C7["C7　从 QP 22 起，整帧估计按 K 试算"]
    C6 -->|Change| C8{"C8　上次也是 Change 且中间没停？"}
    C8 -->|是| C9["C9　按上一帧实际大小追 T，细节变化可抬高过低的 QP"]
    C8 -->|否| C10["C10　用变化区域估计按 K 试算，缺面积时取当前与上次变化 QP 的较大值"]
    C9 --> C11["C11　与静止部分按 T 算出的 QP 取较大者"]
    C10 --> C11
    C6 -->|Refine| C12["C12　按 T 和单步额度向下试，见图 E"]
    C7 --> C13["C13　夹到策略范围，Key 和 Change 再套宽带上限"]
    C11 --> C13
    C12 --> C13
```

1. [key_bytes、fit](../../crates/media/src/qp.rs#L319-L334) 从 QP 34 对应 100,000 B/百万像素起算。QP 每加一，预测字节乘 1000 再整除 1104，减一反向换算。逐档试到估计装得下或触及上限。每个实际关键帧按净码流长度和像素量[回算密度](../../crates/media/src/qp.rs#L480-L497)替换初值。首次估计也可能严重偏离真实大小。
2. [AreaSampler](../../crates/media/src/content.rs#L15-L116) 在原画面横纵每 16 像素抽一点，细节权重底数 24。Key 更新样本，Change 比较新旧点。[C8–C11](../../crates/media/src/qp.rs#L387-L449) 用整帧估计 × 变化细节占比 × 0.8。非连续变化从 QP 12 起，细节占比达到 500‰ 改从 22 起。连续变化单次最多降 2、升 10，宽带上限生效时最多升 3。若初算低于 22，还用按 K 拟合的变化区 QP 作下界，此下界最多 22。
3. [wide_cap](../../crates/media/src/lib.rs#L1660-L1663) 在编码码率达到 8 Mbit/s 时打开，低于 5 Mbit/s 时关闭，帧号大于 60 才实际限制 QP ≤ 30。[过期](../../crates/core/src/media/budget.rs#L137-L146) 要求已有证据且年龄超过有效期，首图没有证据时并不触发 C4。实际分支见 [K 与 QP 选择](../../crates/media/src/lib.rs#L2027-L2059)。测量入口 `coarse_next` 可一次跳过 `next`，默认首图未指定它。

## D　首帧初始化与帧内编码请求

[OpenH264Backend::open](../../crates/media/src/soft.rs#L104-L125) 使用屏幕实时模式，关闭内部码控、跳帧、自适应量化和背景检测，帧内周期设为 `u32::MAX`。软件向各空间层[写入固定 QP](../../crates/media/src/soft.rs#L244-L270)。图 C 逐档试算只操作预测值，下面两张图才实际调用编码器。

```mermaid
flowchart TD
    D1{"D1　新开后端的第一帧？"} -->|是| D2{"D2　图 C 选出的 QP 小于 30？"}
    D2 -->|是| D3["D3　改为默认 26，首帧直接用真实画面初始化"]
    D2 -->|否| D4["D4　保留所选 QP，先编同尺寸黑帧并丢弃结果"]
    D1 -->|否| D5{"D5　本次要求关键帧？"}
    D5 -->|是| D6["D6　force_intra_frame"]
    D4 --> D6
    D6 --> D7["D7　层 QP 不同时更新，失败则报错"]
    D5 -->|否| D7
    D7 --> D8["D8　编码真实 I420 画面"]
    D3 --> D8
    D8 --> D9["D9　返回净码流，IDR 或 I 都记为 key"]
```

[D1–D4](../../crates/media/src/lib.rs#L2061-L2068) 的界线是默认 26 加 4。故 QP 29 会变 26，30 会多做一次初始化。黑帧只在 [submit](../../crates/media/src/soft.rs#L161-L233) 内使用，没有协议帧号。丢参考后同尺寸强制编码走 D5。后端也可能自行出关键帧，单看 `key=true` 无法确认具体 NAL 类型。

## R　大面积变化超限时只重编一次

```mermaid
flowchart TD
    R1["R1　得到首次真实输出 B 字节、请求 QP 为 q"] --> R2{"R2　原计划为 Change 且 D 非零？"}
    R2 -->|是| R3{"R3　没有面积信息或变化点数占比 ≥ 500‰？"}
    R3 -->|是| R4{"R4　B 严格超过 2K 且 q 低于策略上限？"}
    R4 -->|是| R5["R5　从 max(22, q + 1) 起，用 B 逐档拟合 K"]
    R5 --> R6{"R6　新 QP 通过宽带上限检查？"}
    R6 -->|是| R7["R7　同一画面再交一次，要求关键帧，取第二次结果"]
    R2 -->|否| R8["R8　保留第一次结果"]
    R3 -->|否| R8
    R4 -->|否| R8
    R6 -->|否| R8
    R7 --> R9["R9　仅最终码流进入 QP 历史并加帧头"]
    R8 --> R9
```

[R2–R7](../../crates/media/src/lib.rs#L2079-L2096) 检查最初的帧种类，首图和丢参考恢复的 Key 均不走重编。R3 看点数，图 C 看细节权重。R5 的[起点](../../crates/media/src/qp.rs#L468-L477) 是 `max(22, q + 1)`。第一次调用已推进编码器状态，第二次要求帧内编码以切断对未发布结果的依赖。最多重编一次，仍可能超过 K。[submit_soft](../../crates/media/src/lib.rs#L2374-L2408) 要求同步返回匹配的 token，失败则返回错误。

## E　静止画面如何补清晰、何时停止

[QpMap](../../crates/media/src/qp.rs#L104-L161) 记抽样点的估计 QP。Key 全部覆盖，Change 对变化点覆盖、未变点取新旧较小值，Refine 对所有点取较小值。未知区域清空映射，后续退回单个 QP。它记录编码决策，不能证明接收端仍持有同一份参考画面。

```mermaid
flowchart TD
    E1["E1　B4 通过，取静止区最粗 QP，缺映射用当前 QP"] --> E2{"E2　还能降低一档且累计增量不超单步额度？"}
    E2 -->|否| E6{"E6　候选 QP 低于当前 top？"}
    E2 -->|是| E3{"E3　累计增量 ≤ 普通预算 T？"}
    E3 -->|是| E4["E4　候选 QP 降一档"] --> E2
    E3 -->|否| E5{"E5　这是第一档？"}
    E5 -->|是| E7["E7　允许越过 T 降一档"] --> E6
    E5 -->|否| E6
    E6 -->|否| E8["E8　refine_left 清零，返回无输出"]
    E6 -->|是| E9["E9　经图 D 编码，按最终帧更新映射"]
    E9 --> E10{"E10　更新后最粗 QP ≤ 12？"}
    E10 -->|是| E11["E11　已收敛，停止请求细化"]
    E10 -->|否| E12["E12　refine_left 置 255，等待下一次任务"]
```

[增量](../../crates/media/src/qp.rs#L186-L199) 是各较粗档与候选档之间整图估计的字节差，按该档静止点细节量占全图的比例加权求和。无映射时直接算整图之差。[单步额度](../../crates/media/src/lib.rs#L2361-L2367) 是链路码率 200 ms 可传的字节数，缺链路码率时用 2K，D 为零时不限。[refine_floor](../../crates/media/src/qp.rs#L340-L368) 在 Change 里也用来约束未变区域，此时没有单步额度和首档越预算例外。

[on_frame](../../crates/media/src/lib.rs#L2097-L2122) 遇实际关键帧就按 Key 更新。[finish](../../crates/media/src/lib.rs#L2189-L2222) 为未收敛的软件帧反复置 255，这个值表示继续请求。E8 可能在仍高于 QP 12 时停止，后续仅有带宽回升不保证重新申请任务。[wants_refine](../../crates/media/src/lib.rs#L2499-L2505) 还会因强制关键帧或待检查尺寸返回真。

## 调试时按什么查

在仓库根目录用[慢软件世界](../../crates/e2e/bench/user-startup-2026-12-10/worlds/cc66a4eff8ad467f.world)和 [trace](../../crates/e2e/examples/trace.rs#L69-L104) 取证。输出目录选空目录。该世界用真实 OpenH264 编码，完成时间用模型时钟。

```sh
env -u PEERDESK_ESTIMATOR cargo run --locked --release -p peerdesk-e2e --example trace -- \
  --departures crates/e2e/bench/user-startup-2026-12-10/worlds/cc66a4eff8ad467f.world \
  target/trace-h264-encode
```

按 [opportunities.csv](../../crates/e2e/src/departures.rs#L62-L85) 的 `at_us` 找 `decision=start`，再用 [frames.csv](../../crates/e2e/src/frame_path.rs#L226-L253) 的 `captured_us` 找出帧结果。只有[延后完成且有输出](../../crates/e2e/src/session.rs#L884-L892)才填满编码字段。[同步路径](../../crates/e2e/src/frame_path.rs#L119-L178) 的部分字段为 NA。无匹配行还可能是任务未在观察窗内完成。

| 图中位置 | 可查证据 | 判断边界 |
|---|---|---|
| A1–A11 | 前帧 `verdict`、`settled_us`，当拍 `loss_notice`，下个任务 `lost_ids`（竖线分隔）和 `key_reason` | `skipped`、`timeout` 还需经过 A6。帧表没有协议参考号，`trigger_frame` 表示触发解码的包所属帧。 |
| B1–B12 | `source_changed`、`pending_change`、`encoder_request`、`view_change`、`restore_native`，再看 `scale_permille,width,height` | 画面本拍未变，仍可能在编码早先积压的变化。帧表未单列最初的 Kind。 |
| C1–C13 | `budget_bytes,rate_bps,rate_evidence,big_frame_us,qp` | 可按 C 复算 K。`shadow_big_bytes` 只观测。未记录面积、密度、宽带开关及每档估计。 |
| D1–D9、R1–R9 | `key,key_reason,qp,payload_bytes` | QP 是最终请求值。载荷减 [6 字节帧头](../../crates/core/src/video.rs#L18) 才是最终净码流，缺第一次大小、试算 QP、黑帧耗时与独立重编耗时。 |
| E1–E12 | `link_bps`、连续帧 QP、各拍 `encoder_request`，真机看任务结果 `NoOutput` | 无逐点映射、候选增量及停止原因。单凭无输出分不清等待、已收敛、单步装不下。 |

[关键帧原因](../../crates/media/src/lib.rs#L2155-L2173) 仅在实际出关键帧时写入。优先取已登记的“有帧丢了（接收端解不了后面的帧）”“编码分辨率变了”“控制端窗口大小变了”或“整屏变化编出来远超大帧时限，按实际大小重编成关键帧”。否则按尺寸写“第一帧或尺寸变了”，其余写“编码器自己出的”。多个条件同时满足只给一个原因。

[已有单测](../../crates/media/src/lib.rs#L3190-L3219) 给了一组可核查的顺序。第 1 帧 320×192，原因是“第一帧或尺寸变了”。调用 `on_lost(1)` 后，第 2 帧同尺寸、原因变为丢帧，第 3 帧没有关键帧原因，第 4 帧改用 500‰ 后为 160×96，原因是“编码分辨率变了”。另见[首次初始化](../../crates/media/src/soft.rs#L410-L436)和[过期及重编](../../crates/media/src/lib.rs#L5325-L5362)用例。

真机另有三种不同粒度的证据。

- [每秒日志](../../crates/net/src/host.rs#L975-L988) 在 `peerdesk::stats` 的 INFO 级查“编码 任务”。[EncodeWindow](../../crates/net/src/diag.rs#L91-L167) 输出耗时均值/最大值、出帧数、大小、关键帧原因、QP 中位数/最大值和预算使用率。汇总无法把 QP 逐个配给关键帧。
- 启用会话记录时查 [frame_record](../../crates/net/src/host_record.rs#L216-L259) 的 `frame_id,class,outcome,qp,key_reason,timing`。[class](../../crates/core/src/record.rs#L720-L731) 按最终关键帧标志与任务变化位分类。首份输出的 `setup_us > 0` 时，编码器的 `encode_us` 只累计实际计算时间，任务总耗时 `took_us` 包含准备。仿真的 [encoded_us](../../crates/e2e/src/session.rs#L744-L777) 是模型完成时刻。
- [PEERDESK_FRAME_LOG](../../crates/net/src/framelog.rs#L1-L14) 指向文件时，E 记采集时刻，K 记录[完成切片后](../../crates/net/src/host.rs#L916-L931)的时刻和分片体总字节，包含校验。K 行标记任务完成，零输出也可能写入，不能据此认定为关键帧或已经发上链路。
