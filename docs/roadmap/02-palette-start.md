# 02 将屏幕重复颜色从第一幅 H.264 的背景分出

2026-12-12，独立仿真分支 `v1-codex-palette-start`。zlib 试验 `d75f767`，索引区间编码试验 `a40ddaa`。仅在明确指定的实验名下运行，未更改客户端、真实握手和默认首帧。开放桌面端前需要独立能力协商和硬件路径验证。

## 为什么尝试

[低预算复现](02-low-budget.md) 中，1280×720 合格首图实测至少 158877 B，150 kbps 在 3 秒内的理想额度为 56250 B。继续只换节奏器或加强重传，无法解决这个样本的初始字节量。参考 [RFC 6143](https://www.rfc-editor.org/rfc/rfc6143) 的颜色表与矩形更新，以及 [ITU-T H.264](https://www.itu.int/rec/T-REC-H.264) 的预测参考关系。桌面有大量精确重复色。把文字笔画当一般视频去做变换和量化，容易在锐利边缘花较多字节。

## 设计和可复现条件

- 同次 RGB 采集上有界抽样，按频率及颜色确定主背景和最多八种重复色。无需识别文字。若可替换比例太低则直接用原编码器。静态照片、透明渐变或多数颜色不重复的内容可能无收益。
- 选中像素在背景副本里用主色代替。背景保持原始分辨率，以项目所用的 OpenH264 编成独立 IDR。颜色值和每像素索引位于本实验专用容器中，一起计入发送、分片、纠错和重传。只在整帧回解后恢复颜色，逐像素与原始 RGB 算亮度 PSNR。不能把包含这个容器的数据交给普通 H.264 解码器。
- [索引编码](02-index-coding.md) 仅改变无损层。颜色只覆盖最终显示副本，不改编码器与解码器的 H.264 参考。实验中第二幅改回完整视频，需要重新编码前一幅省去的细节。这会引发新的流量峰值与画质反复，需要专门检查。
- 固定 QP 组用于找边界，不能保证下一张图也达到 38 dB。实用版本必须进行本地独立回解核验和失败回退。CABAC 限双方软件支持，仍须检查旧硬件能力。编码开销依世界设置由时钟注入，表中不含硬件初始化和物理上屏。

## 实测

720p 低预算样本沿用 30 帧静止、60 帧滚动、30 帧静止。三种种子，16 组设置，完整四秒，不删无显示场景。全屏普通 IDR 的 QP 24、25 均未在窗口内显示。使用 [zlib](02-palette-zlib.csv) 与[区间索引](02-palette-low.csv) 的 42 对实验中，首幅亮度数值逐项一致。CABAC QP 30 三种种子从约 2069 ms 降至 1378 ms，首幅 38.166 至 38.241 dB。但结束时仅 22.91 至 27.40 dB。仍然失败。

|1440×900 用户回放，QP 28|首图 ms|首幅亮度 dB|
|---|---:|---:|
|20 Mbps，无计算时钟|408.600|38.403|
|20 Mbps，慢软编|513.205|38.403|
|20 Mbps，慢软编后切窗|563.218|38.403|
|700 kbps，慢软编|826.171|38.403|

QP 29 同批仅 37.978 dB，判失败。QP 28 的 700 kbps 静止桌面后续有约 2697 ms 低于 32 dB，切窗段也有未显示。不能只看首幅。

[75 场 Azure 开发回放](02-palette-azure.csv) 是同一桌面、不同配对容量及丢包。10 秒内 69 场首幅达到 38 dB，其中 29 场在 1 秒内、52 场在 3 秒内。17 场超出三秒另有 6 场未显示。结束时只有 44 场保持 38 dB，27 场有明显模糊。原有世界、终止时刻和不可用值均保留。出处为 Microsoft MMSys 2024 BWE Challenge，Khairy 等，arXiv:2403.06324，CC BY 4.0。链路 RTT 和抖动是合成条件。另见[首任务冷启动敏感性](00-cold-clock.md)。

## 复验

```sh
cargo test --release -p peerdesk-e2e --lib -- palette:: encode_time:: encode_time_is_written only_real_h264_with
cargo run --release -p peerdesk-e2e --example palette_start -- 1 2 3
cargo run --release -p peerdesk-e2e --example desktop_metrics -- --first-flight=palette28 crates/e2e/bench/user-startup-2026-12-10/worlds/*.world
python3 -I scripts/mmsys_worlds.py --cases all --out wan --sizes 1440x900 --rtt-ms 180 --seconds 10 --fps 30 --workload startup --encode-us 150000
cargo run --release -p peerdesk-e2e --example desktop_metrics -- --first-flight=palette28 wan/*.world
```

本机 release 使用 opt-level 3、16 个代码生成单元、关闭 LTO。15 项测试通过。包括受损数据、索引越界、原尺寸恢复、后续帧与同一 H.264 解码器裸参考输出一致、旧路径开关和成本时钟。没有用跨实验组的差异替代同组基线验收。
