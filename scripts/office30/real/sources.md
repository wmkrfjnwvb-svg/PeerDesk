# 发送端历史事件提取

`extract.py` 读取已脱敏归档里的相对事件时钟、补充批次录制和仓库自带的 11 月录制。导出的帧为原编码结果，未用合成动作替换。仅限固定历史输入下的开环分析。重排后真实编码大小、接收反馈、拥塞、排队和丢包都可能变化，不能用原记录证明新策略的实际收益。

在仓库根目录用 Python 3.10+ 运行。第一个输入取自[归档 a26acd9](https://github.com/wmkrfjnwvb-svg/PeerDesk/tree/a26acd98ba30985be2b25ad8ff8935e753c6493f/benchmarks/office/2026-12-19)，原文件不需要解密。可选的 `--logs` 指定本地补充批次的独立目录，仅扫描直属的 `.pdsr` 文件。省略该参数将少 7 份完整发送录制、4,874 帧及补充测量。11 月输入从仓库相对路径读取。每次用空目录，生成结果放在仓库以外。

```sh
python3 -B scripts/office30/real/test_extract.py
python3 -B scripts/office30/real/extract.py --events /path/to/events.csv.xz \
  --logs /path/to/supplement --out /path/to/new-directory
```

## 去重和覆盖

|批次|短号|发送录制|输出帧|
|---|---|---:|---:|
|12 月 19 日公开归档 A01–A17|P0001–P0585|357|811,793|
|补充 6647800|X01–X08|7|4,874|
|[11 月归档](../../../docs/research/data/real-logs/README.md)完整录制|N0001–N0036|28|20,714|
|完整合计|按单端录制统计|392|837,381|
|11 月未结束，独立存放|U0001、U0002|1|420|

- P 沿用原归档短号。补充包 22 份按文件内容去重为 17 份，再按角色与完整事件序列比对。发送用任务结束相对微秒、帧号和字节数，接收用事件相对微秒、帧号和解码微秒。D01–D09 与 A01 重合，仅保留补充字段和去重指向。其余按事件数排序，短号与[补充摘要](../seeds/extra.csv)一致。X 和 D 仅在该固定批次内稳定。N 和 U 分别按 tar 中完整录制和未完录制出现顺序独立编号。N0001 与旧文本 N001 不作配对。
- `coverage.csv` 的 role 为 0 发送、1 接收。complete 要求单次正常记录结束标记、无缺口和坏块，duplicate_of 指向已有来源。接收侧 237 份另行回放。双端没有共用时钟或足够关联字段，不按帧号跨来源配对。no_output 包含未产生码流的任务，这些任务可能重用帧号，不能算作发送帧。已知未覆盖的 3 份附件和 1 份 12 月未完成录制见[来源清单](../sources.md)。
- `partial_coverage.csv`、`partial_frames.csv`、`partial_feedback.csv` 仅含 11 月两个没有结束标记的文件对应记录。U0001 有 420 个发送帧与 533 条反馈，U0002 仅接收。不能据此判断会话尾部或与完整录制合并计数。

## 数据契约和因果边界

时刻均为该录制内相对微秒，空字段表示未知。输出仅含匿名短号和数字，未保存地址、绝对时刻、文件名、会话标识、原文、图像、按键或其他原始负载。编码格式对照 [record.rs](../../../crates/core/src/record.rs) 和[归档导出器](../../office-replay/recordings.rs)。

- `frames.csv` 用 source、frame_id 定位一帧。done_us 是编码结果交回会话循环的时刻，capture_us 用记录中的采集年龄回推，encode_us 是编码阶段耗时。不能用二者直接推出确切开编或上网时刻。原 P 归档的采集年龄和编码耗时用零代表缺测，提取时转为空。完整集中 43,734 帧缺编码耗时。bytes 是原码流字节数。kind 为 0 内容、1 关键帧、2 精修。fps 为原配置。budget_bytes、qp、hardware 为字节预算、编码量化参数和硬编标记，旧版未知 QP 留空。
- `feedback.csv` 有 783,992 条发送端处理反馈的观测。frames 中的 rate_bps、rtt_us、feedback_us、queue_us、loss_permille、in_flight_bytes 取严格早于 done_us 的最后一次反馈。392 帧无此前反馈。rate_bps 是控制器当时给出的码率，不能当作物理带宽。若决策放在更早的采集或开编时刻，必须另按 feedback.csv 的 at_us 限定可见记录，避免提前看到结果。
- settled_us 为反馈 floor 首次覆盖此帧的发送端处理时刻，含作废的帧。1,061 帧未见覆盖，保留为空。无逐帧肯定确认掩码，不能将该值当作真实签收、解码或实显时刻。回放时仅在到达该时间后使用。
- `measures.csv` 的 814,872 条非探测测量记录来自原始画面分片，不含纠错或重传。按 source、frame_id 对齐。sent、arrived、lost 是分片数，wire_bytes 含包头，send_span_us 和 recv_span_us 为原始发包、收包跨度。at_us 是处理测量的时间，不能拿它替代收齐时刻。X 批次还可读取 first_send_us（首片交给 QUIC 的相对时刻）及测量前后的容量估计。P 归档缺这些字段，`supplement.csv` 保留 3,277 条 A01 重复录制提供的附加测量，使用原 P 短号，可按 source、frame_id、at_us 匹配，只补缺项，不追加计数。未见报告的帧不推断为丢失。
