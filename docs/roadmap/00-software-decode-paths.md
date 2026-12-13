# 同一份软件 H.264 回解后，亮度评分会变吗

**会。** 在 322×240 的文字桌面上找到同一份 IDR 跨过 38 dB 的样例。固定的 1280×720、1366×768、1440×900 样本均未见跨线。实验分支 `codex/h264-display-path` 从 `ce41f97` 导出诊断，未修改评分、产品、仿真时钟、基准和控制策略。两条路径都在 CPU 上还原原尺寸 RGB。结果不代表显卡实显。

## 先认清路径

```mermaid
flowchart TD
    A[同一软件 H.264 码流] --> S[同步像素仿真]
    A --> F[固定解码时钟的像素仿真]
    F --> W[DecodeWorker 内的 L1Rgb]
    S --> R[H264Decoder.decode]
    W --> R
    R --> X[OpenH264 write_rgb8 和像素打包]
    A --> D[桌面控制端软件回退]
    D --> N[H264Decoder.decode_picture]
    N --> P[I420 复制并交错为 NV12]
    P --> G[通常由 GL 着色器采样显示]
    P --> C[GL 失败或 CPU 核对图像]
    C --> V[Picture.to_screen 调用 nv12_to_rgb]
    X --> L[本次使用现有 luma_psnr 对源图核对]
    V --> L
```

- [同步](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/dbf54c1bebbb8f6349a275dc2130f51c80e0360f/crates/core/src/media.rs#L2479)调用 `decode`。[固定时钟](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/dbf54c1bebbb8f6349a275dc2130f51c80e0360f/crates/e2e/src/decode_clock.rs#L14)中的 `L1Rgb` 保留默认 [decode_picture](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/dbf54c1bebbb8f6349a275dc2130f51c80e0360f/crates/core/src/video.rs#L316)，它调用 `decode` 并复制 RGB。[显示](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/dbf54c1bebbb8f6349a275dc2130f51c80e0360f/crates/e2e/src/lib.rs#L1232)虽然调用 `to_screen`，收到的是 RGB。两个时钟没有因这个方法名切换颜色算法。
- [控制端](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/dbf54c1bebbb8f6349a275dc2130f51c80e0360f/crates/net/src/controller.rs#L308)用 [DecodeWorker](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/dbf54c1bebbb8f6349a275dc2130f51c80e0360f/crates/core/src/media.rs#L2322)，自动解码器在[软件回退](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/dbf54c1bebbb8f6349a275dc2130f51c80e0360f/crates/media/src/lib.rs#L562)时使用 [decode_picture](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/dbf54c1bebbb8f6349a275dc2130f51c80e0360f/crates/media/src/lib.rs#L2689)。桌面 [GUI](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/dbf54c1bebbb8f6349a275dc2130f51c80e0360f/crates/client/src/gui/viewer.rs#L754)优先让[显卡](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/dbf54c1bebbb8f6349a275dc2130f51c80e0360f/crates/media/src/gl.rs#L65)处理 NV12，有线性纹理采样及可选的亮度锐化。只有 GL 失败等 CPU 路径才使用[这里核对的整数转换](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/dbf54c1bebbb8f6349a275dc2130f51c80e0360f/crates/core/src/frame.rs#L346)。未测硬件解码、截图缩放、显卡或物理屏幕。
- [直接 RGB](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/dbf54c1bebbb8f6349a275dc2130f51c80e0360f/crates/media/src/lib.rs#L2656)由锁定的 [openh264 0.9.10](https://docs.rs/crate/openh264/0.9.10/source/src/decoder.rs)按解码宽度分派。Linux x86-64 本机具备 AVX2。宽度不被 8 整除时用浮点截断。被 8 整除时，[AVX2](https://docs.rs/crate/openh264/0.9.10/source/src/formats/arch/x86_64_avx2.rs)每次处理 16 像素，最后不足 16 的 8 像素由 [wide](https://docs.rs/crate/openh264/0.9.10/source/src/formats/arch/wide.rs) 浮点截断。不能把本机结果外推到无 AVX2 的平台。

## 逐像素及跨线证据

[诊断程序](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/dbf54c1bebbb8f6349a275dc2130f51c80e0360f/crates/e2e/examples/software_decode_paths.rs)沿用 `first_frame_cost` 的直接软件 IDR 请求，核对 NAL 和切片 QP。每个样本只压一次，两台新建的软件解码器读取同一片内存。分数均由原 [luma_psnr](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/dbf54c1bebbb8f6349a275dc2130f51c80e0360f/crates/e2e/src/lib.rs#L1020) 与同一张源图对比。检查原有 32、38 dB 和[同源回落检查](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/dbf54c1bebbb8f6349a275dc2130f51c80e0360f/scripts/frame_quality.py#L95)的 36 dB。正负号统一取 NV12 经 CPU 转换减去直接 RGB。

[原始 598 行](evidence/2026-12-13/software-decode-paths/quality.csv.gz)每个不同的通道均为 +1。核对方法为每行最大绝对差不超过 1，带符号总差等于有差异的通道数。不能由此推出每张图的 PSNR 都会提高。

- QP 28 的 320×240 灰阶图完全一致，彩色图有 304 个像素不同。322×240 分别为 36,816、65,588 个，328×240 分别为 691、1,989 个。宽度为 16 的倍数时，全部差异都在红通道。AVX2 在 64 倍定点精度分别截去亮度乘积的半单位和红色色度乘积的四分之一单位，最后加 32 右移 6 位。核心转换按 256 倍一次加 128 右移 8 位。
- [合成文字桌面](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/dbf54c1bebbb8f6349a275dc2130f51c80e0360f/crates/e2e/src/content.rs#L150)先固定 QP 12–45。前三种小图各 4 个种子，其余各 1 个。表内仅这 544 张桌面首图，不含 6 张灰阶和彩色图，也不含另行挑选的 48 张近阈值图。

|桌面尺寸|不同像素数范围|分差范围 dB|翻转次数|
|---|---:|---:|---|
|320×240|22–852|−0.00104 至 +0.00343|0|
|322×240|40,673–63,783|+0.01934 至 +1.96103|36 dB 共 3 次|
|328×240|1,622–2,474|+0.00082 至 +0.07305|0|
|720×450|401–1,893|+0.00001 至 +0.00280|0|
|1280×720|1,065–3,634|−0.00011 至 +0.00367|0|
|1366×768|542,835–851,196|+0.02487 至 +1.88226|0|
|1440×900|1,354–5,272|−0.00001 至 +0.00278|0|

追加组按首轮接近三个门槛的 QP 换种子，322×240 取 26、29、35，种子 5–12，另有 5 张跨 36 dB、3 张跨 38 dB。1366×768 取 25、28、34，种子 2–9，无跨线。没有样本翻转 32 dB。此组有意靠近边界，不可作总体发生率。

|尺寸 / 种子 / QP|码流 B|直接 RGB dB|NV12 经 CPU dB|结论|
|---|---:|---:|---:|---|
|322×240 / 1 / 29|10,603|35.979800|36.185741|跨 36|
|322×240 / 7 / 26|12,171|37.895714|38.187270|跨 38|
|1366×768 / 1 / 25|184,833|38.056103|38.320700|均过 38|
|1440×900 / 1 / 25|227,436|38.041214|38.041623|均过 38|

## 单线程成本

[原始 160 批计时](evidence/2026-12-13/software-decode-paths/cpu.csv)。单位 ms/帧，先算每批均值，再取 8 批中位数。Linux AMD EPYC 7763，单核、nice 10，取 `/proc/thread-self/schedstat` 的实际执行时间。另存墙钟。本机还有其他任务，不能把这里的耗时填入产品或仿真作固定时延。

|尺寸|直接 RGB|仅出 NV12|仅 CPU 转换|出 NV12 再 CPU 转换|
|---|---:|---:|---:|---:|
|320×240|0.924|0.767|0.468|1.263|
|322×240|2.024|0.829|0.469|1.292|
|1280×720|10.367|8.718|5.363|13.825|
|1366×768|26.921|10.187|6.029|16.973|
|1440×900|14.236|12.205|7.172|20.687|

每个尺寸重用种子 1、QP 28 的同一份 IDR，四种路径轮换顺序。每批各预热 3 帧，小图 240 次，大图 20 次。直接路径只计 `decode` 到借用 RGB，未计下游复制。仅出 NV12 包括 I420 整理，未计上传和着色器。仅 CPU 转换复用已解好的 NV12。末列单独实测。1440 的直接 RGB 批均值范围为 13.514–16.455 ms，CPU 回退为 18.651–30.824 ms。1366 两条路径的相对先后相反，和解码宽度改变 SIMD 分派一致。不同尺寸也有不同图像和压缩复杂度，不能把整段差值归给舍入或 SIMD。

## 复验

`9d106ec` 定向测试 2 项、格式和示例 Clippy 通过。先以已知的两个像素核对差异计数，再用 322×240 IDR 验证 `to_screen` 与对真实 NV12 平面直接调用 `nv12_to_rgb` 完全一致。构建有原有网络库告警。本次只测独立帧，没有测增量帧、全表、跨平台或实机。不得选择分数较高的转换替代既有验收路径。

```bash
export CARGO_BUILD_JOBS=1 CARGO_INCREMENTAL=0 CARGO_TARGET_DIR="$PWD/target"
export CARGO_PROFILE_RELEASE_LTO=false CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16
cfg='profile.release.package.peerdesk-e2e.opt-level=3'
cargo --config "$cfg" test --release --locked -p peerdesk-e2e --example software_decode_paths -- --test-threads 1
cargo --config "$cfg" build --release --locked -p peerdesk-e2e --example software_decode_paths
d=$(mktemp -d)
b="$CARGO_TARGET_DIR/release/examples/software_decode_paths"
# 将 4 换成本机可用的一个 CPU 编号。仅 --cpu 依赖 Linux 的线程调度统计。
nice -n 10 taskset -c 4 "$b" >"$d/quality.csv"
nice -n 10 taskset -c 4 "$b" --cpu >"$d/cpu.csv"
grep ',true' "$d/quality.csv"
python3 -IB - "$d/cpu.csv" <<'PY'
import csv, statistics, sys
from collections import defaultdict
groups = defaultdict(list)
with open(sys.argv[1], encoding="utf-8") as f:
    for row in csv.DictReader(f):
        groups[row["width"], row["path"]].append(int(row["thread_ns"]) / int(row["count"]) / 1e6)
for key, costs in groups.items():
    print(key, round(statistics.median(costs), 3))
PY
```
