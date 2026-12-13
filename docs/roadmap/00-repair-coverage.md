# 补发时能否让尚未覆盖的原片等一轮

2026-12-13，独立实验 `codex/h264-repair-coverage`，从 `acafbeb` 起步。红测 `69772fc`，发送端实验 `91318ca`，离线核对 `7d7fb38`、`fe62585`。**拒绝。** 在 7 个微软世界中相对 v1 有 38 项退步，相对冻结有 73 项。减少重复补发确实可以降低流量，后续冻结、清晰度和等待不能一起守住。没有修改 v1、lab、冻结表、原始场景或原断言。

## 之前的共同假设

- [连续进度后缀 9d06a08](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/9d06a08/docs/roadmap/00-progress-tail.md)只看完整后缀仍在前进，窄带反例却是首次真正请求，主表五场退 16 项。接收进度不是实际补发过的证据。
- [首图计时 ad92f4f](02-repair-budget.md)按新进度、实际发送时刻和剩余预算估计下一次机会。长 RTT 和窄带下，误等一轮可能来不及修复。整场不能按首幅是否更早代替。
- [改排队顺序 44398e5](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/44398e5)不删请求也会改变后续同片按 RTT 重传的资格。[同源修复 4696a08](00-h264-repair-experiments.md)还说明原片缺口数与 RS 需要的不同符号数有区别。
- 上述方案对未收到的尾部都隐含一个条件，接收端继续进展时，下一次反馈仍有机会补齐真损失。回报产生、发送端处理、补发申请、实际交网和接收端到达是五个不同事件。连续进度没有承诺下一轮确认会到。

## 本轮只分开同一帧的两种请求

[逐包对账](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/a98c7bbd42dfa079271c7cd0d4af9e1ac1b713c9/crates/core/src/media/network.rs)保留已有计量，另按实际发送历史去重。只有报告右端能在本端对账且在环形序号空间向前推进，才能将结果交给此次补发判断。旧报告不回退右端，交付样本与判丢计时仍按原逻辑处理。报告右端还须是收到的同帧原片。包序号来自 [on_packet_sent](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/a98c7bbd42dfa079271c7cd0d4af9e1ac1b713c9/crates/core/src/media.rs)，不从分片号、发包计划或发布时间推算。

[请求扫描](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/a98c7bbd42dfa079271c7cd0d4af9e1ac1b713c9/crates/core/src/media/repair.rs)保留旧的额度、请求顺序、队首补发与最短间隔。只在同一帧第一次真正获准补发的片有明确缺口时，才对这一份报告中随后扫描到、已等足间隔而尚未覆盖的原片让出本轮。该帧已经有一份补发进入重传表，后续任何一轮都不会再等。没有凭未覆盖推断成功或丢失。接收端照常索要，若不再收到新请求，发送侧没有额外唤醒保证。

```mermaid
flowchart TD
  N[网络按原片真实交网序号对账] --> R{新到达报告右端可对账且前进}
  R -- 否 --> V[沿用原补发规则]
  R -- 是 --> H{H.264 且无整帧请求且末包是收到的原片}
  H -- 否 --> V
  H -- 是 --> C[按原序扫描 缓存 队列 间隔 额度]
  C --> D{本来能批准这一片}
  D -- 否 --> X[保留原跳过或截断原因]
  D -- 是 --> G{本轮已首次批准同帧明确缺口且该片在右端之后}
  G -- 是 --> W[只记 outside_report 不排队不消费额度]
  G -- 否 --> P[批准并记入补片表]
  P --> S[节奏器实际出队后填写交网时间]
  P --> C
  W --> C
```

[debug.csv](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/a98c7bbd42dfa079271c7cd0d4af9e1ac1b713c9/crates/e2e/src/frame_path/debug.rs)用 `outside_report` 单列，反馈汇总仅当非零时写 `deferred`。原先的 `too_early`、`capped` 和未交网计数不混入此类。离线 [retry_evidence.py](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/a98c7bbd42dfa079271c7cd0d4af9e1ac1b713c9/scripts/retry_evidence.py)检查同帧已获准、间隔和总数，不为延后项生成虚构的重传。只有报告内容、发送端时刻与本机队列可在线用。下文生成和实际到达时间均为回放时钟，用于事后核实。

## 首差和后续冻结

ms-09235 / 12 的[主对照逐片表](evidence/2026-12-13/repair-coverage/v1-requests.csv.gz)里，622 个获准补片中 369 个原片在已处理报告的右端以外，327 个在反馈生成和处理之间到达，6 个更晚到达，36 个观察窗内未见到达。这里仅统计原片此前从未被已处理的报告覆盖、本份报告有序号且原片号在最右序号之后的情况。回放内未跨序号回绕。仅凭右端不能区分这三类。

[实验逐片表](evidence/2026-12-13/repair-coverage/coverage-requests.csv.gz)有 30 帧、167 项 `outside_report`。150 个原片在反馈返回期间到达，17 个未见到达。8 片在后来一轮获准补发。不能把两次整场补片数之差解释成暂缓片数。

1. 首次分歧在第 172 帧。反馈 198 于 11,100,000 µs 生成，到 11,127,322 µs 才处理，原片序号 570、571 明确未到，右端 579 已到。本轮都补分片 5、6。原规则也批准 15–27，这 13 片在实验里暂缓。28–36 仍因没等足 77,878 µs 跳过。反馈 199 到 11,147,513 µs 才处理，实验补 17、23、34、35、36。该帧两版均于 11,127,513 µs 实显，早于这次追补。重传从 20,513 降到 7,379 B。
2. 后续参考与估计必须重放。第 173 帧两版均以 QP 42、67,143 B 发布，补发从 42,731 降到 26,015 B。第 174 帧同在 11,433,219 µs 开编，网络目标仍为 6,364,797 bps。但最近报告的排队估计从 909 变成 8,145 µs，编码器输入码率从 4,998,960 变为 4,262,160 bps，QP 候选从 38 改成 39，编码载荷从 17,674 变为 5,576 B。不能把第一幅节省的字节按后续帧数外推。
3. 实验第二次打字出现一次冻结。17,666,490 µs 发第 289 帧，两个原片和一个校验均未到。第 290 帧到达后，回报 409 在 17,827,975 µs 已能看出包号 2998–3000 缺失，尚无缺帧请求。回报 410 在 17,846,859 µs 携整帧请求，两片当即补发。17,873,519 µs 解出 289 并显示 290，等待 207,029 µs。此处没有推迟任何片。更早的分歧已经改变后续发送序列，不能说第 172 帧的延后直接造成了第 289 帧丢失。

## 同一原世界双表

[主对照](evidence/2026-12-13/repair-coverage/v1.csv)取仓内 `pre-fix.csv` 对应世界，[冻结](evidence/2026-12-13/repair-coverage/frozen.csv)取 `ms144/baseline.csv` 对应世界。[候选](evidence/2026-12-13/repair-coverage/ms.csv)未开同源显示。箭头从 v1 指向候选，最后两列按[主对照逐项](evidence/2026-12-13/repair-coverage/ms-v1.txt)和[冻结逐项](evidence/2026-12-13/repair-coverage/ms-frozen.txt)分别计。

|轨迹 / 种子|冻结次数|最长等待 ms|补发片数|发送 B|退 v1|退冻结|
|---|---:|---:|---:|---:|---:|---:|
|09235 / 12|0→1|139.8→207.0|622→377|6,975,304→6,178,787|8|16|
|09235 / 4|0→0|151.4→186.6|588→428|6,786,797→6,557,677|11|10|
|05729 / 11|6→7|575.8→385.0|395→370|1,930,788→1,763,087|9|16|
|05729 / 2|9→6|535.7→535.7|348→346|1,786,866→1,840,075|5|4|
|02560 / 1|1→0|201.9→119.6|563→323|6,818,561→6,767,369|5|6|
|02683 / 4|16→16|906.2→906.2|226→226|802,111→802,111|0|16|
|02703 / 11|2→2|264.7→264.7|266→266|1,576,089→1,576,089|0|5|

## 静止、交互与结束后再看三秒

使用仓内 [v1 阶段与逐帧基线](evidence/2026-12-13/h264)与[本次原始结果和差异](evidence/2026-12-13/repair-coverage)。三组严格阶段检查都因缺值或零显示退出 2。下表仅为逐项定位，用相同字段方向、同一阶段的线上码率代替重复的字节计数，不把缺值算作提升。每组世界构成不同，不跨组相加。冻结表只有微软长会话，未给静止和交互世界套用跨世界数值。

|场景|可比退步|缺值|零显示段|显示帧数|冻结次数|线上 B|逐源回落次数|
|---|---:|---:|---:|---:|---:|---:|---:|
|静止 8 场|31|2|0|284→221|0→0|13,444,539→10,660,983|7→2|
|交互 45 场|486|50|1|1,629→1,597|77→81|75,024,407→68,244,445|4→9|
|另延长 3 秒的 6 场|58|1|0|269→252|12→9|13,450,582→11,378,637|0→3|

- 静止中 08923、07304 原先分别在 5,943.492 和 4,888.709 ms 首次达到 38 dB，实验内都未达到。05604 末图从 25.44 到 43.66 dB。回落次数减少有时只是没有先达到清晰线。
- [相同源版本响应](evidence/2026-12-13/repair-coverage/actions-input.csv.gz)共 855 个新源，793 次共同覆盖，358 次变快、435 次变慢。新增覆盖 10 次，两臂都未覆盖 52 次。阶段中仅操作之后的静止段就有 154 个可比退步。另加三秒的 6 个世界里 62 次共同覆盖，31 快、31 慢，追加静止阶段仍有 22 项退步。
- 典型反例是 q0635 切窗 `8fe0e7054bc98fab`。源 2 于 1,933,314 µs 出现，首次实显等待从 149.717 降到 48.014 ms。主对照在 2,879,581 µs 达 36 dB，2,947,346 µs 达 38 dB。最后 7.066596 s 静止段又显示 8 帧，末图 43.11 dB。实验最后一次显示在 2,915,622 µs，35.935 dB，源 2 全程未达 36 dB。最后静止段没有新显示记录，仅发 19,200 B。阶段 `blurry_ms=0` 使用[低于 32 dB 的线](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/a98c7bbd42dfa079271c7cd0d4af9e1ac1b713c9/crates/e2e/src/lib.rs)，与逐源 36 dB 和阶段清晰线 38 dB 分开。

[切窗主对照编码](evidence/2026-12-13/repair-coverage/q-reference-encode.txt.gz)与[实验编码](evidence/2026-12-13/repair-coverage/q-candidate-encode.txt.gz)给出最后停在这张图的原因。主对照第一次切窗在 1,999,980 µs 开编第 23 帧，QP 48，编码体 27,303 B。实验 1,933,314 µs 开编第 21 帧，QP 51，编码体 12,327 B。两版最后一帧分别是第 46、36 帧。两次都有 `selected=12 whole=true converged=true`。实验中 2,899,971 µs 起 [213 次采集机会](evidence/2026-12-13/repair-coverage/q-candidate-opportunities.csv.gz)均为 `encoder_request=false` 和 `unchanged`。最后静止段的 16 包均为探测。编码器认为细化到头，并不能证明用户实显已经达到清晰水平。

另外按同一规则核验三个场景的[补发决定与后续真实发送](evidence/2026-12-13/repair-coverage)。下表不按后续是否实显倒推发包决定。观察窗没看到原包不等于它永久丢失。

|场景|有延后帧数|延后片数|原片在反馈返回期间到达|原片未见到达|后来获准补发|
|---|---:|---:|---:|---:|---:|
|05729 / 11|13|31|27|3|8|
|05604 静止|4|39|26|13|8|
|08923 静止|10|66|38|28|28|

05729 / 11 还有 1 个原片在反馈处理之后才到。08923 第 8 帧在回报 35 首次分歧，原规则批准 0、2、4、6、7，实验批准 0、2、4，回报 36 又补 6、7。第 8 帧比原版早显示 163,337 µs，第 9 帧补发却从 4,776 增到 9,552 B，没有单独显示。不能按被节省的某一份请求判断最终体验。

## 复验

红测先观察到收到 1、3、4 三片补发，预期先补 1。增加下一混合请求不得再次暂缓、第一轮纯尾部、原缺口未获准、旧报告、整帧、无报告和序号回绕。定向 29 项、完整核心 604 项、E2E 调试 1 项、离线补发对账 4 项、格式和核心 Clippy 通过。构建有原有网络库警告。未跑全部 144 场、平台或实机。

```bash
unset PEERDESK_ESTIMATOR
export LC_ALL=C CARGO_BUILD_JOBS=1 CARGO_INCREMENTAL=0 CARGO_TARGET_DIR="$PWD/target"
export CARGO_PROFILE_RELEASE_LTO=false CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16
cargo fmt --all -- --check
cargo clippy --locked --release -p peerdesk-core --lib --tests --no-deps -- -D warnings
cargo test --release --locked -p peerdesk-core --lib -- --test-threads 1
cargo --config 'profile.release.package.peerdesk-e2e.opt-level=3' test --release --locked -p peerdesk-e2e --lib -- frame_path::debug:: --test-threads 1
python3 -IB -m unittest discover -s scripts -p test_retry_evidence.py
cargo --config 'profile.release.package.peerdesk-e2e.opt-level=3' build --release --locked -p peerdesk-e2e --example batch --example desktop_metrics --example trace
d=$(mktemp -d)
b="$CARGO_TARGET_DIR/release/examples"
m=crates/e2e/bench/ms144/worlds
e=docs/roadmap/evidence/2026-12-13/repair-coverage
"$b/batch" --jobs 1 "$m"/{4470478e18e2e176,513f2901ec789db8,585ee80ec37407b8,c8699f6bd667384b,93f84b7c8b3abb9b,31dbc47f8f2e8a24,85c026cbf60f41be}.world >"$d/ms.csv"
for ref in v1 frozen; do
  python3 -IB scripts/paired-compare.py --strict "$e/$ref.csv" "$d/ms.csv"
done
s=crates/e2e/bench/mmsys-startup/observations/replay-4fc78650
python3 -IB scripts/mmsys_worlds.py --catalog crates/e2e/traces/mmsys24/dev --cases ms24-09002 --out "$d/control" --workload startup --rtt-ms 180 --sizes 1440x900 --seconds 10 --fps 30 --encode-us 150000
python3 -IB scripts/frame_interactions.py "$d/actions"
python3 -IB scripts/frame_interactions.py "$d/tail" --observe-tail
"$b/desktop_metrics" --frames "$d/static-frames.csv" "$s"/*.world "$s"/drops/*.world "$d"/control/*.world >"$d/static.csv"
for g in actions tail; do
  "$b/desktop_metrics" --frames "$d/$g-frames.csv" "$d/$g"/*.world >"$d/$g.csv"
done
"$b/trace" --departures --encode "$m/4470478e18e2e176.world" "$d/trace"
python3 -IB scripts/retry_evidence.py "$d/trace" >"$d/retries.csv"
```

逐阶段用 `compare_desktop_metrics.py` 和 `phase_diagnostics.py`，输入按 `paired_input.py` 配对，显示回落用 `frame_quality.py`。逐包按反馈号连接 `feedback.csv` 与 `debug.csv`，按帧号、原片号匹配 `pacing.csv` 中的 `original`，再按真实数据报号查 `arrivals.csv`。同片多次批准按实际出队顺序核对。逐片表的 `next_approval_us` 表示相同帧和原片后来首次再获批准，不保证出队、到达或显示。主对照逐包数据采用相同世界、同指纹的调试回放，切窗逐包基于 `acafbeb` 的同版本工具。压缩表均用 gzip。
