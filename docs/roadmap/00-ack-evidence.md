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

## 静默补报与按需询问

两次实验都使用真实 H.264、原有世界和随机数布局，另开 `--temporal`。主体对照仍是 `v1-codex@7ebd23e5`。额外的双向包都按实际长度进入仿真链路。布局 1 双向取随机数会相互影响，不能把所有后续变化归结为几份回执的净开销。

- [静默补报 bd19089](https://github.com/wmkrfjnwvb-svg/PeerDesk/tree/bd19089a43bdfa84c9d4da02de228811e87c8a83)只在最新结算位肯定、一个本地重组期限内没有下一份反馈时额外报一次。普通回执会取消计划。8 场共触发 6 份补报。
- [按需询问 45e3c01](https://github.com/wmkrfjnwvb-svg/PeerDesk/tree/45e3c015e98fe2b799ac1b8b70df61cf52ddbb0b)只在剩一帧未结算、发送队列和编码器均空时，在原判丢时刻之前预留往返、排队和两端调度时间。每帧最多询问一次。请求以独立控制数据报经过正向仿真，接收端在下一拍按真实状态反馈，有常规回执就合并。询问不续期，无法制造确认。该原型只在实验双方约定，不具备线上协商。8 场共发出 5 份请求，每份 24 B。两份反馈由询问单独触发，不能据此断言其他三份请求都丢了。

|八场静止回放|已显示后仍超时|位图明确否定|正向总字节|回程份数 / 字节|逐项退步|
|---|---:|---:|---:|---:|---:|
|原对照|5|28|13,444,539|2,114 / 215,130|基准|
|[静默补报](evidence/2026-12-13/h264/bd19089-ack.csv)|2|28|12,957,516|2,064 / 210,305|5 场 12 项|
|[按需询问](evidence/2026-12-13/h264/45e3c01-ack.csv)|4|18|12,691,004|1,975 / 202,407|4 场 9 项|

45 场动作也都拒绝合入。按同窗发送速率和字节只计一次，静默补报有 19 场 141 项退步，按需询问有 21 场 99 项退步。两版都新增 1 段没有显示帧，缺测另记。冻结总数都从 77 降到 76，整场合计不能替代逐段门槛。原有缺测与新缺画面的严格比较均不通过。

**共同假设需要修正。** 两项实验都期望仅靠让传输确认更早到达，就能让桌面的显示质量、刷新率和响应一起改善。发送端已结算、参考链可用和用户看见画面分属不同阶段。07304 的原先超时消失，两版的静止实显都由 3.6 降至 2.9 fps。05604 补报使首次清晰从 6.346 秒推迟到 8.596 秒。后续把回执作为证据单独验证，桌面是否需要细化、什么时候处理最新输入由发送端另行决定，停止增加同类补报时机。

[复验用表](evidence/2026-12-13/h264)中，文件以提交号开头。八场、六场和 45 场分别带 `static`、`early`、`actions`。按[交互回放](00-h264-temporal.md)生成动作，分别在对应实验分支执行以下命令。原逐帧比较脚本及诊断脚本使用实验室分支版本。

```sh
cargo build --locked --release -p peerdesk-e2e --example trace --example desktop_metrics
# 静默补报使用 --reconfirm，按需询问使用 --query
flag=--reconfirm
out=$(mktemp -d)
bin=target/release/examples
"$bin/desktop_metrics" --temporal "$flag" --frames "$out/frames.csv" "$actions"/*.world > "$out/actions.csv"
for w in "$worlds"/*.world; do
  "$bin/trace" --temporal "$flag" --departures "$w" "$out/$(basename "$w" .world)"
done
```
