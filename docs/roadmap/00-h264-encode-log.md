# 软件 H.264 编码诊断日志

对照[编码图 A–E、R](00-h264-encode-map.md)。默认关闭。在仓库根目录运行 [trace](../../crates/e2e/examples/trace.rs) 并指定新的输出目录，`--encode` 只接受真实软件 H.264 世界，可与 `--departures`、`--temporal` 组合。

```sh
env -u PEERDESK_ESTIMATOR cargo run --locked --release -p peerdesk-e2e --example trace -- \
  --departures --encode \
  crates/e2e/bench/user-startup-2026-12-10/worlds/cc66a4eff8ad467f.world \
  target/trace-encode
```

新增的 `encode.log` 每行一项任务，按空格分隔 `字段=值`。同一任务里的黑帧初始化、真实编码和重编共用一行。字段取自[实际判断分支](../../crates/media/src/lib.rs)，未经过的分支可缺列，`NA` 表示该值未提供。关闭开关不会删除旧目录中的日志。

## 从开编时刻查到帧号

1. 在 `opportunities.csv` 查 `decision=start` 的 `at_us`。同一会话按这个时刻找 `encode.log`。无输出任务不会消耗帧号，仅凭 `frame_id` 可能把多次任务当成一帧。
2. 查同一 `frame_id` 且 `captured_us=at_us` 的 `frames.csv` 行。对实际完成的帧，`final_bytes + 6 = payload_bytes`，差额是帧头。仿真会在开编时调用真实编码器，延后到模型完成时刻才发布。即使 `outcome=encoded`，窗口结束前仍可能没有发布。
3. `setup_us,first_us,retry_us` 来自本机后端计时，分别为初始化、首次真实计算和再次真实计算的用时。它们随负载变化。仿真时刻 `encoded_us` 由模型决定。切勿用这三个耗时向前或向后推算仿真事件。

| 图 | 日志字段和判断 |
|---|---|
| A、B | `fresh` 表示软件后端新建或重开，`force_key` 是请求标志。丢参考需再查帧表的 `lost_ids,key_reason`。静止时 `outcome=wait` 表示尚未停够，`inactive` 表示已无细化请求，`no_improvement` 表示试算后 QP 降不动。 |
| C | `kind` 为计划帧种类。`target` 是普通预算 T，`allowed` 是大帧额度 K，均为字节。`limit=rate` 用编码码率乘时限，`stale` 回退 T，`unlimited` 用 u64 最大值。`bps` 为夹限后的编码码率，`rate_from_sender=false` 时从 T 和帧率折算。 |
| C | [choose](../../crates/media/src/qp.rs) 给出 `source` 和 `candidate`。来源依次可为关键帧估算 `key`、连续变化 `previous`、按变化面积估算 `area`、缺面积时的 `history`、静止 `refine`、显式指定 `override`。变化帧的候选值尚未叠加静止区下界。`cap` 是宽带上限，`selected` 是送入首帧规则前的 QP。 |
| D | `asked` 为第一次真实编码请求的 QP。`prime=true` 表示首帧计划先编黑帧，和下方的重编独立。`first_key,first_bytes` 是第一次实际结果。`key` 同时包含 I 和 IDR，QP 没有从码流反读。 |
| R | `whole` 表示通过变化点数条件或缺面积信息。`retry=ineligible` 表示不属于变化帧、点数不满足或未限大帧。`not_needed` 表示未超过两倍额度或 QP 已到顶。`blocked_by_cap` 表示候选 `retry_qp` 被宽带上限否决，`encoded` 表示确实编码第二次。取 `final_qp,final_bytes,key` 判断最终输出。首次或再次提交失败分别记 `outcome=first_error` 和 `retry_error`。 |
| E | [refine_floor](../../crates/media/src/qp.rs) 从 `step_top` 试到 `step_floor`，最后试算的累计字节增量为 `step_last_bytes`。`step_stop=cap` 或 `budget` 表示最后试的一档被单步上限 `step_limit` 或普通预算挡住，`first_over_budget` 表示接受了超过 T 的第一档，`minimum` 表示已到最低 QP。`converged` 根据最终更新后的估计 QP 表判断。 |

[作用域收集器](../../crates/media/src/encode_log.rs) 只在调用线程内暂存文本，嵌套和栈展开时恢复上一层。长回放的内存用量随任务数增长。作用域外沿用日志目标 `peerdesk::h264_encode` 的 TRACE 级别，[产品文件日志器](../../crates/net/src/logfile.rs) 默认最多收 DEBUG。无需更换全局日志器。日志不含像素、抽样点、码流、输入内容或错误原文。转换、打开后端等在逐帧决策之前就失败的任务可能没有这一行。

## 对照结果

基准 `745b430`，实现 `4f17170`。三场分别跑基准、分支默认和分支开启 `--encode`，均带 `--departures`。逐一比较 `frames.csv`、`opportunities.csv`、`pacing.csv`、`arrivals.csv`、`feedback.csv`、`features.csv`、`trace.txt`、`phases.txt`。三组原文件逐字节相同。

| 世界 | 任务 | 窗内发布 | 指纹 |
|---|---:|---:|---|
| [慢软件](../../crates/e2e/bench/user-startup-2026-12-10/worlds/cc66a4eff8ad467f.world) | 18 | 18 | `9ad8700519864dc4` |
| [ms24-05604](../../crates/e2e/bench/mmsys-startup/observations/replay-4fc78650/drops/15edc0e2b7ae56bd.world) | 46 | 45 | `b850030addc7aa7a` |
| [ms-02560](../../crates/e2e/bench/ms144/worlds/00f9a3aeb2f4423d.world) | 633 | 534 | `2b029efb55c6b8ce` |

**复核两个容易混淆的判断。** 慢软件首帧 T 为 2,624 B，K 为 7,872 B，候选与请求 QP 均为 49。先初始化黑帧，真实净码流 5,401 B，加头后为 5,407 B。ms24-05604 的第 17 帧在 3,433,299 µs 开编，任务带来丢帧号 `12|13|14`。它沿用原尺寸，`fresh=false force_key=true`，QP 46，净码流 46,633 B 超过 K 的 37,884 B，按 Key 编码，未进入变化帧重编分支。同场第 46 个任务已调用编码器，窗口结束时仍未到模型完成时刻。

ms-02560 是同步编码。633 次开编有 99 次 `wait`，同步帧表中留空的 QP 可从日志查询。三场共 697 个任务，按开编时间逐一匹配成功。597 个已发布帧的帧号、关键帧标志和长度均与日志相符。这些场景都没有触发 R7，不能用它们判断重编是否划算。

[定向用例](../../crates/media/src/lib.rs#L2718-L2804) 另外核对了首帧 QP 29 和 30 的分界、等待 199,999 µs 与 200,000 µs 的分界、单步装不下、丢参考强制恢复、过期预算，以及嵌套和异常展开后的作用域。实际[超限重编](../../crates/media/src/lib.rs#L5509-L5540)由连续小变化后切换整屏的 OpenH264 用例覆盖。
