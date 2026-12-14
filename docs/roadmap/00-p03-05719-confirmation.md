# P0.3　ms-05719 种子 1 为何多等 442 毫秒

同一份 [a838502c29820404.world](../../crates/e2e/bench/ms144/worlds/a838502c29820404.world)，软件 H.264，1280×720。下文只解释该世界的第十个静止段 `sharp_ms[9]`。收端显示成功、送达报告生成、发送端知道送达是三个独立事实。单次丢失送达报告足以引发一次多余的参考重建，影响一直延续到下一次拖动结束。

## 对齐三条基准

|输入版本|第十段到 38 dB，ms|关键帧|补发片数|交网 B|最长等待 ms|
|---|---:|---:|---:|---:|---:|
|冻结表，93aaefc 实跑吻合|0|2|480|6625735|147.3|
|v1-codex 7ebd23e5|517|3|640|7275852|161.2|
|实验回退点 7c224fe 加同源显示|442|3|640|7275852|161.2|
|只让反馈 517 按原路径到达的诊断|0|3|574|7494834|161.2|

[对照行](evidence/2026-12-14/05719/seed1-comparison.csv)保留世界指纹及全部静止段。冻结表没有二进制身份。93aaefc 逐列比对除 wall_ms 外全部一致。7c224fe 的独立诊断构建在不干预时，帧表、交网、到达、反馈、开编、阶段新鲜度和指纹均与未打补丁的回退点一致。

[首探插队](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/e89c2f2/docs/roadmap/00-h264-probe-queue.md)已能解释这一组开场的分片次序变化。它不能证明二十多秒后的 442 ms 全由开场探测决定。此处保留生成编号 517 的反馈之前的全部历史，只动一个反向数据报。

## 用模拟时钟对齐

|会话时刻 ms|可核对的事件|
|---:|---|
|23466.432|滚动最后一幅变化。冻结回放帧 389 预算 23,008 B，选 QP12。回退点帧 383 预算 16,016 B，候选和实际均为 QP13，静止区下限 12。|
|23699.763|回退点单独细化帧 384 到 QP12。发出原片 3851、3852 与校验 3853。3851 未到，另两包到达。|
|23728.640|收端经纠错恢复原片，实际显示帧 384，44.95 dB。|
|23740.000|接收端反馈 517，送达边界 384，位图全 1，长度 57 B。该世界此时链路在线、随机丢包率 102‰。仿真链路实际抽签丢弃这份反馈。单看发送端的 NA 无法得到这一结论。|
|24133.092|尚无后续普通反馈。发送端将 384 判丢，发起关键帧 385，实际 QP37，载荷 103,079 B。|
|24187.588|普通反馈 518 首次向发送端证明 384 已送达，迟了 54.496 ms。|
|24499.755|下一轮拖动开始。先前几帧只补到 QP33。|
|26466.402|拖动最后一次变化。帧 449 的变化区域候选 QP28，静止区下一档估计 20,122 B，超过 18,076 B 预算，最终 QP30。|
|26499.735|进入第十个静止段，当前源版本 392。屏上仍是版本 390 的帧 447。按当前源比较仅 20.36 dB。|
|26533.095|帧 449 显示，版本已追上，35.06 dB，仍低于 38 dB。|
|26699.733|静止确认按上次变化计时，间隔需至少 200 ms。六次开编请求返回等待。首张细化帧 450 才发布。|
|26941.734|QP 从 29 逐步降到 24，帧 455 首次显示达到 39.81 dB。|

等待由相邻事件分开核算，33.360 ms 后屏上得到最新源，再过 166.638 ms 首张细化帧发布，此后逐级编码、传输、恢复和显示用 242.001 ms，总计 441.999 ms。这里的 166.638 ms 属于前述 200 ms 等待的一部分，两者不能相加。

[原版交网](evidence/2026-12-14/05719/reference-pacing.csv.gz) · [到达](evidence/2026-12-14/05719/reference-arrivals.csv.gz) · [反向反馈](evidence/2026-12-14/05719/reference-feedback.csv.gz) · [编码决策](evidence/2026-12-14/05719/reference-encode.log.gz) · [帧表](evidence/2026-12-14/05719/reference-frames.csv.gz) · [源版本](evidence/2026-12-14/05719/reference-freshness.csv.gz)

```mermaid
sequenceDiagram
    participant S as 发送端
    participant Q as 编码器
    participant N as 仿真链路
    participant R as 接收端
    S->>N: 帧 384 两个原片和一个校验
    N->>R: 3852 和 3853
    R->>R: 纠错后实际显示 44.95 dB
    R->>N: 反馈 517 确认 384
    N--xS: 反向丢失 57 B
    S->>Q: 超时，要求恢复
    Q->>S: 帧 385 重新编码 QP37
    R-->>S: 反馈 518 到达，已经超时
    Q->>Q: 拖动结束时受静止区预算约束 QP30
    S->>R: 逐步细化至 455 才过 38 dB
```

## 单变量诊断与限制

[发送端超时](../../crates/core/src/media/flight.rs)以最后有效活动为起点，计入帧期限、两次往返、60 ms 和排空时长。[无活动反馈](../../crates/core/src/media/reports.rs)的间隔为 1 秒。收端已恢复且无缺片，没有新媒体时，丢掉唯一的肯定回执就可能超过发送端等待期限。反过来，真丢失且末片不见时，发送端也可能只看到沉默。假定成功会让断参考持续，直接重编码又会误伤已经显示的画面。

只恢复链路在 23740.000 ms 实际丢弃的那一个数据报。保留原来的生成、序号、内容和发量。恢复时照付串行化和传播时间，用丢包抽签后的随机流副本取抖动，避免仅仅因为多抽一次就挪动全局随机序列。后续真实发包不同会自然改变后面的事件。此干预只供离线归因，绝不回写正式对照，不能作为候选成绩。

[诊断回放](evidence/2026-12-14/05719/restored-frames.csv.gz)中，反馈 517 于 23765.681 ms 被处理，原先触发帧 385 重编码的超时消失，26497.057 ms 即已显示版本 392 的最新画面，44.73 dB，早于静止段起点 2.678 ms。随后又丢失[反馈 583](evidence/2026-12-14/05719/restored-feedback.csv.gz)，帧 444 已显示却再次超时。因而第十段恢复 0 ms，但关键帧总数仍为 3，最长等待未变，发送量反而增加 218,982 B。不能把这一处修复外推到总计 13 项退步。

对该链路 [12 个种子](evidence/2026-12-14/05719/timeouts.csv)逐帧检查，种子 1、2、4、8、9、10、11 共 13 帧超时，11 帧在超时前已实际显示。种子 10 的另外两帧未单独呈现。[八次独立干预](evidence/2026-12-14/05719/single-receipt.csv)中，种子 9 的两个窗口分别从原世界重跑。每次只改变一份报告。反馈编号只用于定位，传输层以方向、时刻和长度核实该次丢失。没有把特定世界、反馈号或未来丢包信息交给在线控制器。

## 复验

以下命令从本实验分支的仓库根目录执行。两个补丁均供诊断，只应用在单独的临时工作树。不要在启用干预的工作树内做门槛测试。

```bash
ev="$PWD/docs/roadmap/evidence/2026-12-14/05719"
w="$PWD/crates/e2e/bench/ms144/worlds/a838502c29820404.world"
out=$(mktemp -d)
for rev in 93aaefc 7c224fe; do
  git worktree add --detach "$out/$rev" "$rev"
  (cd "$out/$rev" && gzip -dc "$ev/$rev"-*.patch.gz | git apply - &&
    CARGO_TARGET_DIR="$out/bin-$rev" cargo build --locked --release \
      -p peerdesk-e2e --example trace --example batch)
done
"$out/bin-93aaefc/release/examples/trace" "$w" "$out/old" 2>"$out/old.log"
"$out/bin-93aaefc/release/examples/batch" --jobs 1 --out "$out/old.csv" "$w" 2>"$out/old-batch.log"
bin="$out/bin-7c224fe/release/examples"
export OBSERVE_DATAGRAM=1,0,23740000,57
unset RESTORE_DATAGRAM
"$bin/trace" --temporal --departures --encode "$w" "$out/reference"
RESTORE_DATAGRAM=1 "$bin/trace" --temporal --departures --encode "$w" "$out/restored"
RESTORE_DATAGRAM=1 "$bin/batch" --temporal --jobs 1 --out "$out/restored.csv" "$w"
unset OBSERVE_DATAGRAM
```

使用未打补丁的 7c224fe 运行 `batch --temporal`，再逐世界运行 `trace --temporal --departures --encode`，用世界哈希作子目录名。运行 `python3 -B scripts/quiet_receipt.py 批量结果.csv 时间线根目录`。脚本逐一检查指纹，只计超时前已经生成的肯定回执，同刻不推定先后。窗口内没有处理记录仍标为未知，只有链路层的独立观察能证实具体丢包。
