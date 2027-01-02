# 实机日志的约定：每个问题看哪一行

为什么有这份：实机测一轮要很久，一轮的日志要能回答下面的全部问题，不能看完再回来加日志。
改字段要升 `v=`，同时改这里的例子；`crates/net/tests/log_contract.rs` 跑一场真实会话，逐个字段和例子比对，对不上就失败（哪些行核对了、哪些是手写的，见“例子”）。

## 怎么读

- 给程序取数的行是 `名字 v=1 键=值 …`，值里有空格的加引号。同一场两端的 `sid` 相同；同一帧两端的帧号相同。
- `…_us` 是微秒，`…_kbps` 是千比特每秒，其余带 `bytes`、`cwnd`、`queued`、`in_flight` 的是字节。
- `at_us`、`handshake_us`、`…_sent_us`、`…_shown_us` 这类时刻从**本端**连接建立算起。两端各用各的钟，差大约半个往返，
  要跨端相减时用 `…_confirmed_us`（被控端收到确认，含一个往返），不要直接减。
- 三个斜杠的是一段时间里的样本：`中位/95 分位/最大/个数`。没有样本写 `NA/NA/NA/0`，没发生的时刻写 `NA`，都不写 0。
- `host_10s_*`、`view_10s*` 每十秒一行，`span_us` 是这一段实际多长；会话结束时把最后不满十秒的也写出来。计数都是这一段里的增量。
- 只观察，不参与任何决定。

## 起步

| 问题 | 看哪里 |
| --- | --- |
| 连上 → 握手完 → 采到第一幅 | `host_start` 的 `handshake_us`、`capture_us`；控制端 `view_start` 的 `handshake_us` |
| 打开编码器用了多久，是不是提前开的 | `host_start` 的 `open_took_us`、`open_frame`。`open_when=first_frame`：现在两个系统都是第一幅画面来了才开 |
| 打开编码器的每一步 | Windows：`打开分步：…`（MF 激活、交设备、协商格式、开始、自检、第一次进、第一次出）。Mac：`encoder_open v=1` 的 `create_us`、`configure_us`、`prepare_us`，加首帧的 `first_output_wait_us` |
| 第一帧编出来：大小、QP | `first_bytes`、`first_qp`、`first_asked_qp`（我们要的）、`first_encode_took_us`（含打开的 `first_opening_us`） |
| 第一个包什么时候发 | `first_first_sent_us`、`first_last_sent_us` |
| 首帧的包串量出链路多快没有 | `train`：`measured` 量到了（`train_us` 时刻、`train_kbps` 速率，首帧剩下的按它送）；`too_small` 首帧不到 8 个包，没量；`unmeasured` 发了没量出来，照旧按起步码率送；`NA` 关了、对端不回到达报告，或者会话有清晰起步而没量出来（看 `verdict`）。开没开看 `low_latency` 行的 `start_train`（只在没谈成清晰起步时起作用） |
| 清晰起步的结论是什么 | `verdict`、`verdict_us`；控制端 `hold`、`train_kbps`。细节在 `决定 清晰起步…` 和控制端的 `清晰起步：…` |
| 清晰帧是哪个编码器编的 | `sharp_submit_us=NA` 是另一个会话提前编的，同时有一行 `清晰起步：清晰帧提前编好（编码器名）…`，没编成有 `没能提前编`；有数就是原来的编码器编的 |
| 清晰帧要的 QP 和实际的、之前被码控丢了几帧 | `sharp_asked_qp`、`sharp_qp`、`sharp_dropped_before`；另有 `hw_drop v=1` |
| 清晰帧发了多久，那一刻的节奏、窗口、本地积压 | `sharp_first_sent_us`、`sharp_last_sent_us`、`sharp_pace_kbps`、`sharp_cwnd`、`sharp_quic_queued`、`sharp_pacer_queued`、`sharp_in_flight`、`sharp_resent`、`sharp_repair_rounds` |
| 硬件编码器每个关键帧当时的限制 | `hw_key v=1`：`rate_kbps`、`min_qp`、`max_qp` 是交这一帧时的，`spare=1` 是提前编清晰帧的那个会话。Mac 的 DataRateLimits 在低延迟码控下不设 |
| 硬件编码器打开后前 2 秒交了几帧、出了几帧、丢了几帧 | `hw_start v=1`（2 秒后第一次出帧时写，更早结束就在关掉时写，看 `span_us`）。`submitted` 减 `emitted` 减 `dropped` 是还在编的 |
| 硬件连丢几帧、为什么 | `hw_drop v=1`（又出帧时写）：`after_key_bytes`、`key_rate_kbps` 是前一个关键帧多大、按多少码率交的，`rate_kbps` 是现在的。Mac 最低 QP 设没设上看 `vt_min_qp_status=`（0 是设上了），没设上就照以前按最低码率交 |
| 控制端：首帧到齐、解完、留着还是显示、为什么 | `view_start` 的 `first_*`、`first_held`、`release_why`：`newer_frame` 等到了清晰帧，`sharp_late` 推算赶不上，`limit` 到时限，`operation` 用户在操作，`verdict_show` 结论就是不等，`no_offer` 对方没带预告 |
| 控制端：清晰帧到齐、解完、显示 | `view_start` 的 `sharp_*`。没谈成等清晰帧时，这里是首帧之后的第一个关键帧 |
| 界面的门槛 | `startup_probe=0（清晰起步决定…）` 是没有第二道门槛；否则 `startup_probe frame=… ready=…`。真正换上窗口看 `first_pull … pull_frame_gap_wait_us=帧/…` 和 `观看窗口首次取图` |

`host_start` 在清晰帧送到（或者没有清晰帧、画面已经补到清楚）后的下一秒写，最晚连上 6 秒时写，会话更短就在结束时写。

## 稳定之后，每十秒

| 问题 | 看哪里 |
| --- | --- |
| 采集间隔、采到画面等多久才编 | `host_10s_encode` 的 `capture_gap_us`、`capture_to_submit_us`；为什么等看每秒的 `画面变化待编 … gates_us=` |
| 编码耗时，断续交和连续交分开 | `encode_sparse_us`（离上一次交 100 毫秒以上）、`encode_continuous_us`。打开编码器的那一次不算 |
| 编码器自己丢了几帧 | `rc_dropped`；`no_output` 是这次没出东西（还没编好、不用补） |
| 帧多大 | `key_bytes`、`change_bytes`、`refine_bytes` |
| 发一帧多久 | `host_10s_send` 的 `encoded_to_first_packet_us`、`send_us`（第一片到最后一片）、`sent_to_confirm_us`（含一个往返） |
| 节奏、估计、往下调的原因 | `pace_kbps`、`target_kbps`（每秒取一次）、`rate_cuts`；每次下调一行 `rate_cut v=1`：哪一帧、多大（`bytes`）、按原来的估计该占线多久（`airtime_us`）、发和收各用多久、抖动。上调看 `决定 容量 …` |
| 各项新机制起了几次作用 | `host_10s_mechanisms`，见下一节 |
| 控制端：收齐、排队、解码、交回、交给界面 | `view_10s` 的 `assembly_us`、`decode_queue_us`、`decode_us`、`handoff_us`、`present_us`、`first_packet_to_shown_us`、`shown_gap_us` |
| 窗口真正画上去 | `界面显示（近 10 s）…`、`pull_frame_gap_wait_us=` |
| Windows 直显开没开、为什么停、量到多少 | `view_display v=1`（状态变了才写）、`view_10s_d3d11 v=1`、`D3D11 直显停用…`（带停用时量到的微秒数） |
| 迟到、跳过的帧 | `expired`、`recovered`、`skipped`、`no_picture`、`queue_overflows`、`nack_parts` |

### `host_10s_mechanisms` 的字段

| 字段 | 意思 |
| --- | --- |
| `small_copy` | 小帧多发了一份 |
| `tail_probe`、`tail_probe_useful` | 最后一帧没回音时重发一片；其中真补上了丢的 |
| `ack_probe`、`ack_probe_answered` | 确认没来时去催的片数；等来回音的轮数（一轮可能催几次，逐次看 `决定 催确认：…`） |
| `limiter`、`limiter_random`、`limiter_undecided` | 大帧前判断丢包是限速器、随机、分不清。证据在 `决定 大帧带宽区间 …（有余额丢 a/b，没余额丢 c/d，说不准丢 e/f）`、`决定 大帧不限速 …` |
| `size_proof` | 帧太小，量到的慢没有当成链路变窄 |
| `key_loss_proof` | 关键帧丢过包才慢，没有当成链路慢 |
| `short_change` | 大片变化按占线 10 毫秒收紧了 QP（只有软件编码） |
| `refine_jump` / `refine_too_big` / `refine_already_sharp` / `refine_link_busy` / `refine_rate_stale` / `refine_off` | 补清晰一步到位：做了；没做的原因依次是一帧补不到、本来就清楚、链路没空、码率估计过期、没打开（只有软件编码） |
| `decode_adapt`、`decode_interval_us` | 因为控制端解码慢开始拉大帧间隔的次数；现在拉到多少，`NA` 是没限 |

## 大变化（切窗口、最大化）

编码后不小于 50000 字节的帧两端各写一行，按帧号对：被控端 `host_large v=1`，控制端 `view_large v=1`。

- `trigger`：`change` 画面变了，`refine` 补清晰，`key:原因` 关键帧。
- `capture_to_…` 都从采到这幅画面算起。`capture_to_clear_us` 是整幅画面补到清晰 QP（不高于 25）的那一帧被确认的时刻，
  `clear_frame` 是哪一帧；3 秒内没清楚写 `NA`。一小块变化的帧很清楚不算整幅清楚。
- 补发看 `resent`（片数）、`repair_rounds`（几轮）；发送时的节奏看 `pace_kbps`。
- 控制端什么时候显示看 `first_packet_to_shown_us`。
- 每十秒最多写 12 行，总数在 `large_frames`：全屏视频每帧都这么大，逐帧的数在 `.pdsr` 会话记录里。

## 操作到画面

约定的口径从被控端发现画面变了算起，到控制端显示，不含网络往返。

- 直接取：`view_10s_input` 的 `change_to_shown_plus_rtt_us` 减同一行的 `rtt_us`。
- 各段：被控端 `host_10s_input` 的 `received_to_injected_us`、`injected_to_change_us`（应用重绘，不在口径里）、
  `change_to_submit_us`、`submit_to_encoded_us`、`encoded_to_sent_us`；
  控制端 `operation_to_first_packet_us`、`first_packet_to_decoded_us`、`decoded_to_shown_us`。
- `gated` 是等编码时被网络挡过的次数。没勾选任何开关也会写。双方都有 `input_stamp` 能力才有数。

## 每一场

- 开头：`session v=1`（版本、提交、编码格式、往返、谈成的能力按名字）、`low_latency v=1`（每项改动开没开、为什么没开）、
  `machine v=1`（系统、处理器）。显卡：Windows 被控端 `视频编码：硬件编码器所在显卡：…`，控制端 `远程画面在显卡上转颜色（NV12）：…`。
  编码器 `视频编码：硬件 …（宽×高）`，解码器 `视频解码：…`。
- 走的哪条路、地址族、拨号各步多久：控制端 `conn v=1 ev=dial`，被控端 `conn v=1 ev=auth side=host` 的 `route`、`family`。
- 为什么断、重连到哪一步：`conn v=1 ev=state`；怎么结束的：`conn v=1 ev=end`（两端都有，没连上、认证没过也有）。
  它们和这里的行用 `link=` 对 `sid=`（都是会话号前 8 位）。`conn v=1` 的全部行见 `docs/research/field-2027-01-01-bugs.md`。
- 结尾：`session_end v=1` 是这条连接的时长和合计，原因只在 `ev=end`。两行都没有就是程序被杀或崩溃。

## 手机控制端

会话循环是共用的，所以 `session`、`low_latency`、`machine`、`view_start`、`view_large`、`rate_cut`、`session_end` 和 `conn v=1` 手机也写，
按这份读，按 `sid` 和被控端对。手机自己的 `phone_*` 行（见 `docs/HANDOFF.md` 开头的表）只写别处没有的：

| 要看的 | 桌面 | 手机 |
| --- | --- | --- |
| 每十秒的收帧、解码、显示 | `view_10s` | `phone_frames`（多一段上屏的 `phone_codec`），不写 `view_10s` |
| 每十秒的操作到画面 | `view_10s_input` | `phone_react`，不写 `view_10s_input` |
| 每十秒的丢包、重传、跳过 | `view_10s` 末尾几项 | `phone_net` |
| 起步 | `view_start`，从连接建立算 | `view_start` 照样有；`phone_start` 是从点连接到上屏的里程碑，含拨号、打开解码器 |
| 结束 | `session_end`，一条连接一行 | `session_end` 照样有；`phone_end` 是整次访问的合计，含重连，没连上也有 |

## 例子

**测试核对过的**：取自一场本机回环会话，`log_contract.rs` 每次都拿真实会话写出的行逐个字段比。数值只是那一场的，字段名和先后是准的。

```text
session v=1 role=host sid=5f0c11aa version=NA commit=NA codec=H264 rtt_us=370 fps_cap=30 start_kbps=1000 max_kbps=30000 view_only=0 caps=h264,input_stamp,stage_timing,fec_rs,transport_cc,sharp_start caps_hex=0x20888201 local_caps_hex=0x20888201
session v=1 role=controller sid=5f0c11aa version=NA commit=NA codec=H264 decoder="" host_os=Linux rtt_us=730 view_only=0 caps=h264,input_stamp,stage_timing,fec_rs,transport_cc,sharp_start caps_hex=0x23888201 local_caps_hex=0x20888201
low_latency v=1 role=host codec=H264 enabled=1 foreground=1 vt_requested=0 vt_zero_delay=0 sharp_start=1 start_probe=0（对端测不了探测包串） probe_ids=0（对端测不了探测包串） decode_adapt=1 steady_slots=1 small_copy=1 tail_probe=1 ack_probe=1 limiter_proof=1 size_proof=1 key_loss_proof=1 short_changes=1 direct_refine=1 start_train=1
low_latency v=1 role=controller enabled=1 foreground=1 sharp_start=1 reports=1 probe_ids=0 stage_timing=1
machine v=1 os=windows arch=x86_64 cores=4 cpu="Intel64 Family 6 Model 78 Stepping 3, GenuineIntel"
host_start v=1 sid=5f0c11aa written_us=2511964 handshake_us=7037 capture_us=9467 open_when=first_frame open_frame=1 open_took_us=249 first_frame=1 first_size=640x360 first_bytes=823 first_qp=45 first_asked_qp=45 first_qp_source=key first_submit_us=9594 first_encoded_us=22794 first_encode_took_us=12712 first_opening_us=249 first_output_wait_us=0 first_first_sent_us=22847 first_last_sent_us=22847 first_confirmed_us=31873 first_pace_kbps=1750 first_cwnd=524288 first_quic_queued=32 first_pacer_queued=0 first_in_flight=1696 first_resent=0 first_repair_rounds=0 offer_us=22660 train=NA train_us=NA train_kbps=NA verdict=refuted verdict_us=31699 sharp_settled_us=NA sharp_delivered=NA sharp_dropped_before=NA dropped=0 clear_frame=NA clear_us=NA sharp_frame=NA
view_start v=1 sid=5f0c11aa written_us=1013987 handshake_us=12586 decoder="" hold=0 train_kbps=NA release_why=verdict_show shown_first_frame=1 shown_first_us=26490 first_frame=1 first_size=640x360 first_bytes=817 first_first_packet_us=23403 first_assembled_us=23403 first_decode_queue_us=110 first_decode_us=2758 first_decoded_us=26379 first_held=0 first_shown_us=26490 sharp_frame=2 sharp_size=1280x720 sharp_bytes=2989 sharp_first_packet_us=62009 sharp_assembled_us=62071 sharp_decode_queue_us=99 sharp_decode_us=8823 sharp_decoded_us=71022 sharp_held=0 sharp_shown_us=71162
host_10s_encode v=1 sid=5f0c11aa at_us=2511964 span_us=2504927 capture_gap_us=33238/34834/39015/75 capture_to_submit_us=75/332/375/76 encode_sparse_us=NA/NA/NA/0 encode_continuous_us=5424/7303/17643/74 rc_dropped=0 no_output=0 key_bytes=823/823/2995/2 change_bytes=154/912/3070/73 refine_bytes=NA/NA/NA/0
host_10s_send v=1 sid=5f0c11aa at_us=2511964 span_us=2504927 rtt_us=119 encoded_to_first_packet_us=28/40/67/75 send_us=0/0/21/75 sent_to_confirm_us=10685/18269/21583/75 pace_kbps=1750/1750/1750/3 target_kbps=700/700/700/3 frames=75 lost_frames=0 nack_parts=2 resent_parts=0 rate_cuts=0 large_frames=0
host_10s_mechanisms v=1 sid=5f0c11aa at_us=2511964 span_us=2504927 small_copy=0 tail_probe=0 tail_probe_useful=0 ack_probe=0 ack_probe_answered=0 limiter=0 limiter_random=0 limiter_undecided=0 size_proof=0 key_loss_proof=0 short_change=1 refine_jump=0 refine_too_big=0 refine_already_sharp=0 refine_link_busy=0 refine_rate_stale=0 refine_off=0 decode_adapt=0 decode_interval_us=NA
host_10s_input v=1 sid=5f0c11aa at_us=2511964 span_us=2504927 rtt_us=119 received_to_injected_us=NA/NA/NA/0 injected_to_change_us=NA/NA/NA/0 change_to_submit_us=NA/NA/NA/0 submit_to_encoded_us=NA/NA/NA/0 encoded_to_sent_us=NA/NA/NA/0 gated=0
view_10s v=1 sid=5f0c11aa at_us=2511918 span_us=2499332 rtt_us=133 assembly_us=0/0/98/75 decode_queue_us=53/123/129/75 decode_us=5020/5458/8823/75 handoff_us=91/173/459/75 present_us=2/2/2/75 first_packet_to_shown_us=5227/5718/9153/75 shown_gap_us=33252/36444/44672/74 frame_bytes=149/1002/3064/75 large_frames=0 expired=0 recovered=0 skipped=0 no_picture=0 queue_overflows=0 nack_parts=0
view_10s_input v=1 sid=5f0c11aa at_us=2511918 span_us=2499332 rtt_us=133 operation_to_shown_us=NA/NA/NA/0 change_to_shown_plus_rtt_us=NA/NA/NA/0 operation_to_first_packet_us=NA/NA/NA/0 first_packet_to_decoded_us=NA/NA/NA/0 decoded_to_shown_us=NA/NA/NA/0
session_end v=1 role=host sid=5f0c11aa duration_us=2512071 frames=75 key_frames=2 lost_frames=0 video_bytes=27037 wire_bytes=28872 resent_parts=0 rc_dropped=0 probe_bytes=0 quic_lost_packets=0 quic_congestion_events=0 input_events=0 input_denied=0 bad_datagrams=0
session_end v=1 role=controller sid=5f0c11aa duration_us=2512025 decoder="" frames=75 decoded=75 expired=0 recovered=0 skipped=0 nack_parts=0 video_bytes=27037 quic_lost_packets=0 input_events=0 input_unacked=0 bad_datagrams=0 first_shown_us=13904 longest_gap_us=44672
```

**手写的，没有测试核对**：按代码里的格式写的样子，数值是编的。回环会话走不到这些地方（大帧、降码率、Mac 和 Windows 的硬件），
字段和实机日志对不上时以代码为准。

```text
host_large v=1 sid=5f0c11aa frame=812 trigger=change key=0 size=1920x1080 bytes=143210 qp=30 asked_qp=30 qp_source=hardware packets=122 captured_us=41250310 capture_to_encoded_us=14210 encode_took_us=9800 capture_to_first_sent_us=14300 capture_to_last_sent_us=61800 capture_to_confirmed_us=104200 capture_to_clear_us=212000 clear_frame=815 pace_kbps=23800 target_kbps=18200 cwnd=524288 quic_queued=32 pacer_queued=0 in_flight=0 resent=4 repair_rounds=1
view_large v=1 sid=5f0c11aa frame=812 key=0 size=1920x1080 bytes=143201 first_packet_us=41282110 assembly_us=52100 decode_queue_us=40 decode_us=6900 first_packet_to_decoded_us=59300 held=0 first_packet_to_shown_us=59500 shown_us=41341610
rate_cut v=1 role=host sid=5f0c11aa at_us=52100400 frame=903 probe=0 before_kbps=30000 after_kbps=24100 sample_kbps=18200 bytes=61200 airtime_us=16320 sent=52 arrived=52 lost=0 send_us=15800 recv_us=26400 stretch_us=10600 jitter_us=1900 dispatch_kbps=31500
hw_key v=1 since_open_us=31200 bytes=110466 rate_kbps=30000 min_qp=38 max_qp=NA spare=0
hw_start v=1 span_us=2000000 submitted=62 emitted=61 dropped=0 first_key_bytes=110466 first_key_rate_kbps=30000 first_key_min_qp=38 spare=0
hw_drop v=1 count=15 span_us=250000 after_key_bytes=110466 key_rate_kbps=1036 rate_kbps=30000 max_qp=NA resumed_bytes=7012 resumed_key=0
encoder_open v=1 backend=videotoolbox size=1440x900 create_us=61200 configure_us=900 prepare_us=18300 start_kbps=30000
view_display v=1 d3d11=Active decoder="硬件 D3D11" reason="-"
view_10s_d3d11 v=1 updates=412 avg_us=640 max_us=5210 over_16ms=0
```

## 写多少，装不装得下

| | 这次加的 | 原来每秒的行（2027-01-02 真机 26 场） | 合起来压缩后 |
| --- | --- | --- | --- |
| 被控端 | 约 13 KB/分钟，全屏视频时加大帧最多约 40 KB/分钟 | 115–217 KB/分钟 | 10–30 KB/分钟，`.pdsr` 另加 4–109 KB/分钟 |
| 控制端 | 约 8 KB/分钟，全屏视频时加大帧最多约 25 KB/分钟 | 116–217 KB/分钟 | 11–30 KB/分钟，`.pdsr` 另加 4–19 KB/分钟 |

30 分钟一场按最多的算：上传约 1 + 3.3 = 4.3 MB，上限 8 MB，装得下。本机日志两份各 8 MB，轮换之后至少留着最近 8 MB，
按最多的 260 KB/分钟是 31 分钟，正好够一场；再长，最早的部分（连接和起步）先被覆盖，长会话之后要看起步就另开一场短的。

上传装不下时先丢什么：会话记录按本次、本角色优先，装不下的整份不带（`skipped=` 写了几份）；文字日志至少留 128 KB，
还不够就从中间丢每秒的行，写明 `omitted_lines=`，头尾和上面约定的 `v=1` 行最后才丢。
