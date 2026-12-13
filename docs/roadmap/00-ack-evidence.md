# 00　按帧核对 H.264 超时、跳过及显示

2026-12-13。使用 `4a4941d` 的 8 场原始 H.264 回放记录，仅读取元数据。[逐场汇总](evidence/2026-12-13/h264/ack-summary.csv)保留所有场景，[33 帧明细](evidence/2026-12-13/h264/ack-frames.csv)只列发送端已判为 `timeout` 或 `skipped` 的帧。按每场实际 `fps` 与各阶段帧数核对，包括 q-0635 在内均为 30 fps、300 帧。每场观察至 9999900 微秒，取 300 × ⌊1000000 / 30⌋。最后一份反馈不能充当会话终点。

- 5 次超时前，5 帧都已有同帧号显示记录。每帧有 1–2 份覆盖它的回执已经生成，结算时仍未在发送端处理。此后第一次处理的覆盖位均为 1，比超时晚 298106–471331 微秒。这些迟到的肯定结论来自后续报告，不能推断最初那份报告最终到达。
- 28 次跳过都在结算时收到明确的位图否定，窗口内未观察到同帧号显示。
- 另有 324 次传输确认，其中 47 帧没有观察到同帧号显示。12 帧截至观察终点未结算，单列 `open`。传输确认本身不能证明已经显示。

## 证据口径

`frames.csv` 按真实 `frame_id` 取 `shown_us`，触发解码的包可能属于另一帧。`pacing.csv` 与 `arrivals.csv` 仅按正向视频序号关联。发出和抵达计原片、纠错及重传的数据报数，排除探测，不能当作互异原片数。回程 `feedback.csv` 序号单独使用。仿真共用时间轴，不能直接套用到未同步的双端日志。

遵循 [Feedback::confirms](../../crates/core/src/adaptive.rs)，只有 `(floor - frame_id) mod 2³² < 32` 才读对应位。按实际处理时间取首份覆盖报告，保留其序号、生成时刻、处理时刻、下界和位图。`at_settlement` 截至该帧结算，`status` 截至指定观察终点，两者均含截止时刻。

|状态|含义|
|---|---|
|not_generated|未观察到覆盖该帧的报告。超出掩码范围也不算明确否定。|
|unprocessed|已生成覆盖报告，尚未观察到发送端处理。|
|late|首次处理已晚于结算，具体肯定或否定见 bit。|
|negative / timely|不晚于结算已处理，分别为否定或肯定。|

输出空白表示观察窗内未知。输入 `NA` 及窗口外事件不作为永久丢失的证据。逐场最后五列只统计异常结算。传入 `--candidate` 对照同名世界，两次运行独立判定，不能假设新旧帧号指向相同内容。

## 复验

按[回放说明](00-network-next.md)准备 q-0635、`drops/*.world` 六场及 ms24-09002 对照，用 `4a4941d` 的 `trace --departures` 逐场保存到 `$records/<世界文件去掉 .world 后缀>/`。已有四张表即可离线运行。汇总目录只读取直接含 `feedback.csv` 的子目录。

```bash
python3 -IB scripts/test_ack_evidence.py
ev=docs/roadmap/evidence/2026-12-13/h264
python3 -IB scripts/ack_evidence.py "$records" --until-us 9999900 | diff -u "$ev/ack-summary.csv" -
python3 -IB scripts/ack_evidence.py "$records" --until-us 9999900 --frames | diff -u "$ev/ack-frames.csv" -
python3 -IB scripts/ack_evidence.py "$records" --until-us 9999900 --candidate "$candidate"
```
