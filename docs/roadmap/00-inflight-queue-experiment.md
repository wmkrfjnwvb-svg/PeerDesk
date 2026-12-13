# 单批提速后的排队余量实验

2026-12-13，基于 `7ebd23e5`。**拒绝合入。** 软件 H.264 三个原始世界对主线归档有 2 项下降，对冻结表有 35 项下降。相同三场在主线归档中原有 47 项低于冻结值。没有复跑完整 144 场或硬件编解码。

## 从哪处分叉

[历史隔离对照](00-baseline-history.md)把两个晚分叉的世界定位到 `6333127 → 8c2f978` 的原始分片总数登记。报告收齐后立即结算，不必等后继原片发出。这一条件改变了测量时刻。下列微秒时刻取自本次实验二进制的发送端记录，时钟从媒体开始算。

- ms-02683 / 4 第 1 帧在 328796 µs 结算，5 发 4 达，接收跨度 155750 µs，容量从 1000000 降到 183984 bps，目标 128788 bps。[历史对照](00-one-batch.md)中的旧版到约 588 ms 才下调。第 40 帧 3 个原片同批发出，全部收到，在 4647296 µs 按 35500 µs 的接收跨度提速，容量从 413964 升至 537232 bps，目标 376062 bps。
- ms-05729 / 11 第 1 帧在 108227 µs 结算，5 个原片共 5304 B 同批发出且全部收到。减掉首片 1194 B，按 32750 µs 的报告跨度得到下界 1003968 bps，目标从 700000 升至 702777 bps。报告时间精度为 250 µs。若跨度多一个量化单位，推算值只有 996360 bps。此处没有改动估计器取值，早期提速与后续每一次卡顿的因果关系仍待隔离。
- ms-09235 / 12 见[升档对照](../research/2026-12-12-h264-log-replay.md)。本实验未改升档判断。

## 只调整在途窗口

`773e8cf` 固定前缀，确认旧版仍会放行，另一组边界通过。`838f9cb` 在产品和仿真共用的 MediaSender 上调整在途窗口。最新已知片数的帧在一个节奏周期内发完且实际提速时，仅在首个后继帧尚未确认、有接收量、未超过一轮原窗口时，把已排队时间从往返以外的 50 ms 余量扣掉。保留两帧下限，测量、编码预算、重传均未改。

ms-02683 / 4 在 4706 ms 报告排队 17679 µs，按 51 ms 往返推算的在途额度由 4747 降至 3916 B，已有 4148 B 未确认。下一幅 4083 B 从旧主线记录的 4733 推迟到 4766 ms。4747 ms 在途 8231 → 4148 B，仿真队列 45185 → 0 µs。仿真队列只用于复核。

|ms-02683 / 4|冻结|主线归档|实验|
|---|---:|---:|---:|
|冻结次数|4|16|3|
|最长等待 ms|555.1|906.2|400.3|
|画面延迟 P95 ms|146.4|207.5|90.0|
|帧数|310|237|336|
|重传片数|193|226|152|
|排队丢包|61|61|49|
|发送 B|834690|802111|736303|
|按帧码率中位 kbps|404|350|204|
|按时间码率中位 kbps|284|322|204|
|深度降档|1|3|2|
|停顿|2|4|3|

另外两个世界除墙钟外与主线归档逐列相同。ms-02683 / 4 实验指纹 `d97120b357f21169`，ms-05729 / 11 为 `8ab2ff7826d58bb4`。两个世界的 batch、trace 和 run_recorded 指纹一致。

## 恢复后连续 69 帧太小

本实验和[单批窗口实验](00-one-batch.md)共享假设，即单独收紧单批提速后的在途窗口可以减少冻结并保住码率。两种实现都退在相同的两项码率中位数。停止沿用此假设。三个决定需分开检查，FrameCc 负责样本资格，MediaSender 负责每帧字节和在途放行，编码器决定实际产物大小。先看恢复阶段证据供给。

轨迹从 21360 ms 起设为 558 kbps。第 209 帧 6 发 4 达，185176 bps 在容差带内。第 210–278 帧全部收到，62 个单片帧、7 个双片帧全部标为 TooSmall。第 279 帧 4 发 4 达，在 27045947 µs 才把容量从 258527 提到 363744 bps。检查这段的源变化、预算、编码大小和反馈，避免把小帧的低供给当作链路容量。已有[校验片间隔实验](00-flight-horizon.md)扩大样本后产生退化。

## 复核

Linux x86_64，Rust 1.97.0，release 关闭 LTO，codegen-units 16，独立构建目录。定向 5 项通过，完整核心库 547 项通过、原有升档 5 项失败。改动 Rust 文件通过 rustfmt，工具链缺 cargo-clippy 可执行文件。未改基线。

```bash
unset PEERDESK_ESTIMATOR
export CARGO_PROFILE_RELEASE_LTO=false CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16
export CARGO_TARGET_DIR="$PWD/target" CARGO_INCREMENTAL=0
d=$(mktemp -d)
mkdir "$d/worlds"
for h in 4470478e18e2e176 513f2901ec789db8 c8699f6bd667384b
do
  cp "crates/e2e/bench/ms144/worlds/$h.world" "$d/worlds/"
done
cargo test --release --locked -p peerdesk-core --lib -- batch_raise a_sent_and_reported_frame_is_measured_without_a_future_frame a_report_for_only_the_sent_prefix_does_not_close_a_larger_frame parity_and_retransmission_do_not_extend_or_reopen_the_original_frame_span
cargo build --release --locked -p peerdesk-e2e --example batch --example trace
bin="$CARGO_TARGET_DIR/release/examples"
"$bin/batch" --jobs 3 --out "$d/experiment.csv" "$d/worlds"
for h in 513f2901ec789db8 c8699f6bd667384b
do
  "$bin/trace" "$d/worlds/$h.world" "$d/$h"
done
for ref in crates/e2e/bench/ms144/baseline.csv crates/e2e/bench/mmsys-startup/observations/replay-4fc78650/ms144.csv
do
  grep -E '^(world_hash|4470478e18e2e176|513f2901ec789db8|c8699f6bd667384b),' "$ref" > "$d/$(basename "$ref")"
  python3 -IB scripts/paired-compare.py --strict "$d/$(basename "$ref")" "$d/experiment.csv"
done
```

trace 的 features.csv 以整毫秒显示时刻。要核对微秒时刻和连续 69 次 TooSmall，在同一 shell 用刚构建的库读取发送端测量。每个库应只有一个匹配的产物。核对标准错误里的指纹与 batch 一致后，再按帧号查输出。

```bash
cat > "$d/measure.rs" <<'RS'
use peerdesk_core::record::Recording;
use peerdesk_e2e::world::World;
use std::path::Path;

fn main() -> Result<(), String> {
    let path = std::env::args().nth(1).ok_or("缺少世界文件")?;
    let w = World::load(Path::new(&path)).map_err(|e| e.to_string())?;
    let (o, bytes) = peerdesk_e2e::run_recorded(&w.scenario).map_err(|e| e.to_string())?;
    eprintln!("{:016x}", peerdesk_e2e::fingerprint(&o));
    let rec = Recording::parse(&bytes).map_err(|e| format!("{e:?}"))?;
    for (at, m) in rec.measures().filter(|(_, m)| !m.probe) {
        println!("{at} {m:?}");
    }
    Ok(())
}
RS
deps="$CARGO_TARGET_DIR/release/deps"
core=("$deps"/libpeerdesk_core-*.rlib)
e2e=("$deps"/libpeerdesk_e2e-*.rlib)
rustc --edition=2021 -C panic=abort -C opt-level=2 "$d/measure.rs" -L "dependency=$deps" \
  --extern "peerdesk_core=${core[0]}" --extern "peerdesk_e2e=${e2e[0]}" -o "$d/measure"
for h in 513f2901ec789db8 c8699f6bd667384b
do
  "$d/measure" "$d/worlds/$h.world" > "$d/$h/measures.txt"
done
```
