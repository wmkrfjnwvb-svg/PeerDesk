# PeerDesk 办公回归

指标和版本见[冻结报告](../../benchmarks/office/office30-replay/README.md)。历史录制用于重放出现过的负载和时序。可控桌面用于比较两个版本的画面和交付。实际运动帧率、面板显示和真实文字清晰度需要相应的记录，缺项保留为 `unknown`。

微软、4G、5G 的逐场验收、断流恢复和归档复算见[网络批次](NETWORKS.md)。34 场短测与网络批次都需通过。

## 首次构建

在仓库根目录执行。使用 Python 3.10 以上标准库和仓库指定的 Rust 版本。构建命令沿用这次软件 H.264 对照的特性组合。下例使用默认 Cargo 输出目录，设置了 CARGO_TARGET_DIR 时改用对应目录。

```sh
export CARGO_PROFILE_RELEASE_LTO=false CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16
cargo build --locked --release -p peerdesk-e2e \
  --features h264-link-service,h264-batch-confidence,h264-stationary-band \
  --example batch --example office_trace
BIN="${CARGO_TARGET_DIR:-target}/release/examples"
```

## 日常回放

每次使用新的输出目录。执行过程无需启动 GUI 或连接真实设备。下载仓库中的分片后无需再找原始附件。单独执行第一条即可检查过去所有已提取录制的事件和固定负载仿真。

```sh
python3 -B scripts/office30/check.py --trace "$BIN/office_trace" --out run-real
python3 -B scripts/office30/check.py --trace "$BIN/office_trace" --frozen --out run-frozen
python3 -B scripts/office30/check.py --trace "$BIN/office_trace" --batch "$BIN/batch" \
  --revision "$(git rev-parse HEAD)" --out run-new
```

|模式|执行范围|可回答的问题|
|---|---|---|
|默认|解出 11 张真实数据表，逐个校验 SHA-256。重放发送、接收、残档和文本，逐录制与冻结的发送模型比较|历史帧大小与控制速率固定时，发送队列完成耗时、超时和截尾是否增加，历史事件能否复算|
|`--frozen`|另解出 68 份软件 H.264 结果，校验 1,054 个文件并复算两组报告|已存两版的结论能否复现。无需重新编码|
|`--batch`|另运行本次构建的 26 个历史症状场景和 8 个 60 Hz 场景，与已存 v1 比较|在同一合成输入下，画质、切窗、响应和新画面间隔是否退步，是否持续达到 30 帧|

每次先看 `status.json`。成功结束且所有选中门槛通过返回 0。已完成评估且有回退或所选稳态目标未通过返回 1。参数或数据错误返回 2，缺少完整结果文件的运行不能用于判胜。冻结版本有已知不达标项，预期 `--frozen` 返回 1。只看命令是否跑完容易把数据完整性当成产品达标。

- `real/sender.csv` 以录制为单位。用匿名短号和帧号在 `real/timeline.csv`、`real/inputs/sender/frames.csv`、`feedback.csv`、`measures.csv` 中定位。后两张表保留所有反馈和原片测量。详细边界见[真实回放](real/README.md)。
- `real/receiver/sessions.csv` 分开记录交付开始、估计完成、刷新投影和串行解码。文本问题分段见 `real/text/issues.csv`，代码见[说明](real/text.md)。
- `history/report` 和 `stress/report` 各自给出 summary.json、motion.csv、switches.csv、typing.csv、still.csv、paired.csv。每行保留世界、动作和刷新相位，violations 标明具体失败项。场景含义见[历史映射](sources.md)及[60 Hz 补测](stress.md)。
- 两组分别检查相对 v1 的退步和独立稳态目标。先去除动作头尾各 100 ms，逐微秒取完整一秒窗，每窗恰好 30 张不同的新源，稳态最大间隔不超过 50,001 µs。最大间隔是本轮额外仿真假设。动作不足 1.2 秒标为证据不足。短动作仍考核首显和尾部。慢解场景用于检查受限表现，不能要求 67 ms 串行服务实际输出 30 帧。
- 首次做比较时使用本次二进制对应的源码提交。程序保存二进制和输入摘要。旧版未写 temporal 标志，本仓库冻结的 v1 档案已按原始调用参数记录。复用外部数据时缺少证据会被拒绝。固定解码的标准 v1 对照使用墙钟与设定下限的较大者，不能用于精确分离主机负载差异。

## 同时测同源画质与解码耗时

在 L1 软件 H.264 世界中写入 `decode_time fixed/4000`，即每帧串行解码 4 ms。改过内容请用新的文件名或重新计算内容哈希。以下独立实验用 `--temporal` 传递同源证据，`--virtual-decode` 按输入耗时安排出图，真实 CPU 耗时仅作诊断。用相同输入和参数分别测两个构建，核对归档中 `temporal.txt`、`virtual-decode.txt`、世界文件和构建摘要。

```sh
"$BIN/batch" --office30 --temporal --virtual-decode --jobs 2 \
  --archive decoded --out decoded.csv worlds
```

解码器必须能确认输出像素属于当前输入。组帧签收、解码完成和屏幕刷新各自计时。解码完成前不计显示，完成后仍按 16 个刷新相位测不同源画面。实机阶段回执会占用回程，实验同样计费。固定工时不代表具体硬件速度。此项与 v1 历史验收分开，原有 34 场的解码配置、时钟与门槛不变。

### 核对实机解码队列

新建补充世界，使用 `decode_time bounded16/4000` 和上面的 batch 命令。16 表示等待队列容量，正在解码的任务单独计数。世界哈希包含等待模式与容量。原 `fixed/4000` 保留无限等待队列，原始 34 场脚本仍只接受已登记的种子。请分别比较有界两端和原始两端的数据。

- `debug.csv` 的 `decode_overflow` 按触发包序号和帧号记录入队拒绝，相关帧不签收。按包序号去重可数出溢出批次。
- `decode_superseded` 是已签收后被新关键帧替代的待解任务，保留已开始的解码。两类丢弃均不计显示。
- `Outcome.decode` 提供溢出批次数、拒收帧号、已替代帧号和终态未完成任务。保留会话原有终止时刻。

## 最小复现

下例在两边都有虚拟时钟支持的同一构建上固定解码时间，只改变 office30 策略。该对照只用于测策略差异。额外的 `--case` 可预选场景。测试单个可承载场景时可再用 `--require-30`。复用归档的世界集合必须与预选项完全一致。

```sh
REV="$(git rev-parse HEAD)"
python3 -B scripts/office30/run.py --fixed-only --virtual-decode \
  --baseline "$BIN/batch" --baseline-id "$REV" \
  --candidate "$BIN/batch" --candidate-id "$REV" --out run-decoder
python3 -B -m unittest discover -s scripts/office30
python3 -B -m unittest discover -s scripts/office30/real
cargo test --locked -p peerdesk-core -p peerdesk-net -p peerdesk-e2e --lib --no-fail-fast
cargo test --locked -p peerdesk-e2e --example office_trace
```
