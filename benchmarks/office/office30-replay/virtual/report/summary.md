# 办公场景离线对照

2 个世界，60 Hz × 16 相位，门禁 `fail`。
其中 2 个世界使用虚拟解码时钟。
GUI 停顿区间（µs） `[]`，显示滞后 0 µs。

| 指标 | 基线 | 候选 |
|---|---:|---:|
| motion_cases | 64 | 64 |
| motion_blank | 0 | 0 |
| motion_never_shown | 0 | 368 |
| motion_late | 671 | 111 |
| motion_no_advance | 0 | 16 |
| gap_unavailable | 0 | 0 |
| window_unavailable | 0 | 0 |
| window_us | 31999104 | 31999104 |
| startup_p95_ms | 657.3120 | 132.2970 |
| tail_status | {'late': 64} | {'late': 48, 'missing': 16} |
| tail_latency_p95_ms | 1169.8270 | 136.4930 |
| tail_blank_p95_ms | 42.6730 | 42.6730 |
| steady_window_us | 19199104 | 19199104 |
| steady_max_gap_us | 560437 | 50000 |
| steady_insufficient | 0 | 0 |
| steady_longest_lt25_us | 299986 | 299986 |
| worst_blank_ms | 660.4370 | 135.4220 |
| longest_lt25_us | 499986 | 499986 |
| switch_status | {'visible': 32} | {'visible': 32} |
| switch_targets | 32 | 32 |
| switch_all_p95_ms | 1184.4100 | 151.0770 |
| switch_visible_p95_ms | 1184.4100 | 151.0770 |
| typing_cases | 0 | 0 |
| typing_sources | 0 | 0 |
| typing_visible | 0 | 0 |
| typing_coverage_pct | — | — |
| typing_in_phase | 0 | 0 |
| typing_timely | 0 | 0 |
| typing_unknown | 0 | 0 |
| typing_final_missing | 0 | 0 |
| typing_final_p95_ms | — | — |
| typing_mean_response_p95_ms | — | — |
| still_cases | 32 | 32 |
| still_missing | 0 | 0 |
| still_end_mean_db | 44.0800 | 44.1098 |
| still_stable_samples | 32 | 32 |
| still_stable_p95_ms | 1534.4110 | 739.6200 |
| still_drop_gt3_ms | 0.0000 | 0.0000 |
| mean_new_fps | 23.0106 | 25.0107 |
| mean_timely_fps | 14.6668 | 14.6668 |
| mean_gap_p95_ms | 42.1878 | 42.1878 |
| mean_gap_p99_ms | 43.7503 | 43.4898 |
| mean_latency_p95_ms | 362.7826 | 105.7515 |
| mean_latency_p99_ms | 366.4286 | 106.7944 |
| mean_advance_p95_ms | 470.8587 | 110.1792 |
| mean_advance_p99_ms | 482.8383 | 112.7845 |
| mean_luma_p10_db | 39.2745 | 39.3796 |
| lt25_us | 15999552 | 15999552 |
| lt25_pct | 50.0000 | 50.0000 |
| eq30_us | 13009625 | 12892996 |
| eq30_pct | 40.6562 | 40.2917 |
| gt30_us | 1972817 | 2056114 |
| gt30_pct | 6.1652 | 6.4255 |
| steady_lt25_us | 9599552 | 9599552 |
| steady_lt25_pct | 50.0000 | 50.0000 |
| steady_eq30_us | 8194407 | 8144408 |
| steady_eq30_pct | 42.6812 | 42.4208 |
| steady_gt30_us | 1271811 | 1305144 |
| steady_gt30_pct | 6.6243 | 6.7979 |

## 同源对照

- common　2055
- baseline_only　193
- candidate_only　391
- neither　305
- below_minus3　0
- mean_delta_p10_db　-0.0185

## 触发规则次数

- motion.latency_p95_ms　1
- motion.luma_p10_db　16
- motion.no_advance　16
- motion.tail_latency_ms　16
- switches.first_db　32
- paired.luma_delta_p10　71

## 口径和局限

- initial_marker_us 指历史连续运动开局后首个静止采样的多余首发标记。只在阶段源计数多一、采样前缀连续且动作可定位时剔除，并复核捕获源编号。
- 按世界哈希、归档身份、解码时钟标记、阶段与源变化时间配对。两侧 virtual-decode.txt 必须同时缺失或内容一致。manifest 可另核对预期场景名称和数量。未提供时无法发现两侧同时漏掉的世界。
- 仅为 H.264 合成归档的 60 Hz 投影。无输入执行、窗口语义、真实 GUI、面板上屏或端到端延迟证据。
- 每行对应一个世界、动作和刷新相位。计数与时长累加所有相位，不能当成独立世界数。mean 为有效行等权均值，空值表示无样本。
- 以 shown_us 加固定滞后作为就绪时刻。GUI 停顿区间 [开始,结束) 内的刷新拍全部跳过，恢复首拍只取最新就绪帧。末阶段结束时截断。
- 滚动、拖动只数阶段内产生且阶段内首次可见的新源。timely 限 100 ms。late 为跨阶段才显示，never_shown 为观察期内未显。
- gap 为相邻可见新源间隔，max_blank 包含首尾空档。latency 从源变化到同源首次投影，仅统计阶段内可见样本。
- advance 为运动源变化至同动作相同或更新源首次投影的等待，允许跨阶段显示。门禁另查该等待 P95/P99 和未推进数 no_advance 不增加。
- 每微秒起点取完整一秒滑窗。lt25、eq30、gt30 是窗口起点时长及其占比，最长连续 lt25 按单阶段计算。短阶段无完整窗口。
- 全段指标保留启动和收尾。steady 在动作首尾各去掉固定 100 ms 后按显示时刻另测，不随首帧到达平移。动作短于 1.2 秒缺少完整稳态窗口。
- 额外仿真假设：require_30 下稳态相邻新画面及两端空档都不得超过 60 Hz 的三个刷新周期（50 ms，另容许 1 µs 取整误差）。
- Typing 统计合成文字源变化，不能证明真实按键执行。覆盖率按观察期内同源首显计，跨段显示单独区分，及时限 100 ms。响应分位数只含已显源。
- 打字门禁要求不丢基线已显源，段内覆盖和及时数不降低，响应 P95 与最慢响应不退步。末源须在下一次变化或观察结束前显示，首显耗时和亮度不退步。无源证据阻断门禁。
- startup 为动作开始到段内首显，tail_blank 为段内末显至段尾，tail_latency 为最后源变化到同源首显，含跨段显示。缺失末源单列。首显和末源延迟不许退步。
- 切窗以每次真实源变化为代理目标，下次变化或观察结束前同源才算 visible。expired 为过期才显示。unknown 无目标证据，单列且阻断门禁。
- switch_all_p95_ms 包含全部已生成目标，过期及其他漏显按正无穷计，结果 +inf 表示分位数落在漏显尾部。switch_visible_p95_ms 仅描述成功样本。
- no_frame 表示无对应帧记录，not_shown 未记录显示，coalesced 刷新前覆盖，outside_horizon 投影超出观察期。
- paired 对照同阶段同源首显亮度 PSNR，差值为候选减基线。仅反映全图亮度保真度，不能证明中文小字、色边、局部回糊或分辨率相同。
- still 跟踪 Idle 最终源至阶段末，含精修。drop_gt3 为较本段同源峰值下降超过 3 dB 的时长，跨源回糊无法判断。汇总排除启动，明细与门禁保留。
- stable_to_baseline 从静止段最终源生效起算，到持续保持基线末态亮度 PSNR 的时刻。未达到或基线末态缺失留空。门禁要求耗时不增加。
- 门禁按明细逐行检查。运动新源和及时帧率以 30 封顶比较，间隔和延迟 P95/P99、最长空档、低于 25 的总时长和最长时长、亮度 P10 不许退步。零新源失败。
- 已生成切窗目标必须显示，首显耗时与亮度不退步。静止末态必须显示，末态亮度、等待和回落时长不退步。同源差 P10 非负，单次损失不超过 3 dB，有基线首显却无交集失败。
- 门禁仅覆盖可观测项目。require_30 额外要求每个运动段都有完整稳态滑窗且所有稳态滑窗恰好 30 个新源，只用于预先指定可承载的持续动作。
