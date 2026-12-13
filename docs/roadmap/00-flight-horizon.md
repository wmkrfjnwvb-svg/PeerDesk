# 00　排队时保留在途预算，链路恢复后如何升码率

2026-12-12。实验分支 `v1-codex-flight-horizon`，只在显式开启特性时生效。三个定位场景通过批量比较。扩大样本后已发现反例，保持关闭。

## 逐包复现

[逐帧跟踪](00-frame-timeline.md)中的 ms-02683 种子 4。原版本的第 166 帧在 17033.163 ms 开始发送。17208 ms 左右已有一份有效报告，排队估计 144365 µs，实收 24850 B/s。仿真记录的队列约 130298 µs。窗口仍有 11720 B 未确认。RTT 52 ms，加上原有固定 100 ms 后，这批包已不计入在途预算。

第 167 帧在 17233.161 ms 开始发，比上一帧首包 521 抵达的 17262.281 ms 还早。522 至 524、531 至 533 在队列中丢失，随后有重传和超时，168 被放弃，169 需重新发关键帧。单改重传计时的[上次实验](00-retry-sample.md)没有消除这个原因。

## 设计与反例

1. `edcb463` 固定报告时刻和未确认帧，先复现仍有积压却允许继续编码。`fdfbe47` 的 [MediaSender](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/2cddee631d4bc2ae2b8052679585bb0c4c27b28d/crates/core/src/media.rs) 只在 H.264 已启用逐包报告且测得排队超过 100 ms 时延长计入预算的时间。余量为 max(100 ms, min(排队 + 50 ms, 帧期限))。有确认就扣除，被动空报告不续期。字节上限、重传间隔和丢失认定不变。媒体定向测试 100 项通过。冻结减少，但恢复后码率下降。
2. `b2e23f8` 延用[校验包间隔实验](00-round12.md)。单片帧及其纠错包若确实一起发、按序收到，可提供拥塞缓解的证据。核心测试 608 项通过。三场还差一项，时间加权码率中位数只有 274 kbps。
3. 回看第 204、205、206 帧，数据和校验长度分别为 1194+441+1200、1087+1093、1194+354+1200 B。两片原始数据的帧连续打断了之前的测量。`cf155c6` 复现预期 329670 bps、实际 219780 bps。`2cddee6` 的[间隔估计](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/2cddee631d4bc2ae2b8052679585bb0c4c27b28d/crates/core/src/framecc/repair_witness.rs) 接受一至两片及随后的校验。定向测试 4 项、核心 610 项通过。

估计要求之前已测到瓶颈。核对已知原片数、序号连续、同批发送、有序实收和长度关系。首片之后收到的字节除以到达时间差加 2 ms 发送节拍和 250 µs 报告精度。到达跨度不足 4 ms 不采。3 秒内三组连续、发送时刻各异的样本取最低值，沿用一次最多升 50% 的限制。没有新增探测流量。收包聚合和时钟精度仍可能影响判断。

## 固定三场的批量结果

下表是 ms-02683 种子 4。时间单位 ms，码率单位 kbps。另两场 ms-02560 种子 6、ms-05729 种子 11 的结果指纹各轮一致。三场参考取自默认回放，[另有独立冻结基线](00-round12.md)。

|版本|帧数|冻结|最长等待|首图|重传|发送 B|队列丢包|按帧码率中位|按时间码率中位|画面延迟 P95|最差阶段 PSNR P10|模糊累计|
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
|默认|237|16|906.2|518.2|226|802111|61|350|322|207.5|14.85|32481|
|延长在途时间|295|3|253.1|518.2|149|721318|28|253|135|109.4|15.62|32481|
|另采单片|287|3|253.1|518.2|152|745470|27|350|274|123.3|15.62|32481|
|另采单片和双片|305|2|253.1|518.2|140|735432|25|394|390|107.4|15.62|32481|

最后一轮 21986、22288、22608 ms 的估计依次从 194 升到 291、436、512 kbps。视频变化时仍有 32481 ms 低于清晰门槛，首图指标只表示第一幅画面的时刻。扩大回放后，同轨迹种子 9 最长等待从 531.5 降至 333.1 ms，冻结从 2 次增至 3 次。逐项拒绝，不能以平均收益替代。

## 复现命令

在 `2cddee6` 下运行。比较时只换功能开关，世界文件、种子、编解码器不变。

```bash
mkdir -p scratch/three
for hash in 00f9a3aeb2f4423d 513f2901ec789db8 c8699f6bd667384b
do
  cp "crates/e2e/bench/ms144/worlds/$hash.world" scratch/three/
done
cargo test --release --locked -p peerdesk-core --lib --features flight-horizon,pair-service
for arm in plain window
do
  flags=()
  test "$arm" = plain || flags=(--features flight-horizon,pair-service)
  cargo run --release --locked -p peerdesk-e2e "${flags[@]}" --example batch -- --jobs 2 --out "scratch/$arm.csv" scratch/three
  cargo run --release --locked -p peerdesk-e2e "${flags[@]}" --example desktop_metrics -- scratch/three/*.world >"scratch/$arm-phases.csv"
done
python3 -IB scripts/paired-compare.py --strict scratch/plain.csv scratch/window.csv
python3 -IB scripts/compare_desktop_metrics.py scratch/plain-phases.csv scratch/window-phases.csv
```

## 扩展回放与未通过项

同一提交开启 `flight-horizon,pair-service` 跑完仓库固定 144 个世界，运行错误为零。对照桌面包 55 场发生变化，50 场至少有一项退步，共 245 项。对照冻结表为 866 项。冻结总数 265 → 247，其中 10 场减少、11 场增加。18 场最长等待变长，18 场画面延迟 P95 升高，30 场显示帧减少。总体冻结减少掩盖了个别场景的损失，不能启用。

三个定位世界另跑 `desktop_metrics`，每个 22 个阶段，合计 66 对。首个缺测在 ms-02560 种子 6 的第 12 阶段。连续静止期间没有新的显示帧，不能由上一阶段推断这次完整的帧率、画质和时延。原工具在首个缺测退出，定位时看不到后面的退步。

`v1-codex-phase-diagnostics` 的 `de52762` 先复现两项失败，`32b8d60` 增加可选的 `--explain`。在原工具已判定证据不足后，单独报告未配对、缺测和其余可核对行的差异。仍返回 2，保留所有原门槛。26 项测试通过。运行以下命令时使用前文导出的两份逐阶段表。

```bash
python3 -IB scripts/compare_desktop_metrics.py scratch/plain-phases.csv scratch/window-phases.csv --explain
```

31 对缺少新帧或静止阶段未达到清晰门槛。35 对可逐行核对，其中有 10 项退步，均在 ms-02683 种子 4。第 10、15 阶段的画面延迟中位及发送开销上升，第 17 阶段末帧 PSNR 下降。第 21 阶段画质 P10、P50 与末帧值下降，P95 时延从 96.793 增至 101.537 ms，发送量从 193.469 增至 256.752 kbps。即便三场汇总通过，这组结果仍拒绝。
