# 00　桌面集成回归与首图实验的区别

2026-12-13。集成分支 `v1-codex-desktop-round2`。延续[上一轮核对](00-round12.md)，不以缺测、平均改善或重复跑到通过替代第一次失败。不发布这个候选。

## 集成结果

|快照|范围|结果|
|---|---|---|
|`32b8d60`|默认发行构建 E2E，全部测试目标|161 通过、3 失败、8 忽略|
|`32b8d60`|默认 144 场，真实软件 H.264|全部完成，0 解码错误。和桌面包 `15ba745` 比，除运行器 wall_ms 外所有列一致。和冻结表比较 798 项退步|
|`32b8d60`|覆盖率首次并行运行|2560 通过、1 失败、23 忽略。音频连续性没有通过|
|`32b8d60`|原样串行重跑|2561 通过、23 忽略，101603 行中未覆盖 1000 行，99.02%|
|`aee2bb2`|再加带填充、每帧变化的 1366×768 图像回归|2562 通过、23 忽略，101623 行中未覆盖 981 行，99.03%|

[像素转换](02-nv12-rows.md)在同机逐位对照，不用时间提速换算画质。项目行覆盖率按 `scripts/coverage.sh` 的范围算，E2E、本机系统接口、Python、Swift 和 Kotlin 有各自的验证范围。两次串行均超过 99%，仍低于前次 99.05%。`3765ba0` 进一步把六项真实回解和读回失败测试纳入默认的媒体单测，先校验编译开关，然后只在测试编码器上单独激活内层逻辑。产品开关未变。

## 默认 E2E 失败

- ms-02560 的 12 次冻结均值、最长等待均值超出门槛。与[旧版分叉](00-baseline-history.md)一致，不能拿界面包的相同结果覆盖原始基线。
- 20 Mbps、RTT 180 ms，1440×900 静止桌面。零计算延迟时，94.244 ms 显示 16.6835 dB 的半尺寸画面，1170.968 ms 才清晰，模糊 1076.724 ms。
- 同一链路叠加慢软编，206.894 ms 首显，首次清晰 2567.078 ms，模糊 2360.184 ms。首眼 38 dB、1 秒首图及严格少于 500 ms 模糊期仍按原断言。启用 [clear-start](02-clear-ms144.md) 后的单项结果不替换默认版。

## 音频重复试验

首次起声后 147 拍中 10 拍静音，原上限 2%。该次未启用分环节观测，无法判断是采集停顿、传输延误还是播放调度。[诊断分支](00-audio-observe.md) `v1-codex-audio-replay` 的 `e084779` 保留原上限，真实 Opus 和回环 QUIC 三项、单独诊断七项通过，连续性独立跑十二次没有再现。保留[定时回放](00-audio-timing.md)及本次失败。仍需失败当次的时序证据。

## 恢复码率与在途额度

另在 `v1-codex-batch-pairs` 的 `26939ea` 联合验证[单批发送](00-one-batch.md)和[连续校验组](00-flight-horizon.md)。启用 `one-batch,pair-service`，核心 612 项通过。用[相同十二场](02-first-visible.md)严格比较，较桌面包退步 7 项，较冻结表退步 117 项。02683 种子 4 与桌面包比较通过，但 09401 种子 4 的流量 1741833 → 1777336 B，降码率 11 → 15 次，帧率变化 7 → 8 次，P95 99.8 → 101.9 ms，模糊 11571 → 11583 ms，码率中位 989 → 929 kbps。02626 种子 7 画面延迟中位 44.2 → 44.3 ms，单这一项也足以拒绝。未合入。

## 复跑

在集成快照下运行。生成桌面包对照时单独切换到 `15ba745`，使用其相同参数的 batch 输出。两个快照各用自己的构建目录。完整比较和运行时间排除范围见 [ms144](../../crates/e2e/bench/ms144/README.md)。

```sh
RUST_TEST_THREADS=1 bash scripts/coverage.sh --offline --locked --no-fail-fast
RUST_TEST_THREADS=2 cargo test --release --offline --locked -p peerdesk-e2e --no-fail-fast
cargo run --release --offline --locked -p peerdesk-e2e --example batch -- \
  --jobs 2 --out candidate.csv crates/e2e/bench/ms144/worlds
python3 -IB scripts/paired-compare.py --strict desktop.csv candidate.csv
python3 -IB scripts/paired-compare.py --strict crates/e2e/bench/ms144/baseline.csv candidate.csv
```

[首图 144 场](02-progress-clock.md)和[跨组 22 阶段核对](02-flight-phases.md)单独记录，均未替换上表。

## 补充验证

`3765ba0` 默认覆盖率全量串行运行通过 2,568 项，忽略 23 项，101,623 行中 955 行未覆盖，行覆盖率 99.06%。默认与清晰首图编译开关下的媒体库均通过 326 项，后者另有 1 项忽略。NV12 定向 4 项通过、1 项忽略，清晰首图 H.264 启动定向 3 项通过。此记录固定到上述提交，后续客户端代码另测。
