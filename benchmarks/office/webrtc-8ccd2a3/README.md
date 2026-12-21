# WebRTC 首轮可复核数据

[反馈时延与滚动延迟](OFFICE_PRESSURE.md) · [打字间隔与普通填充](OFFICE_INTERVALS.md) · [30 Hz 滚动与逐帧预算](OFFICE_MOTION30.md) · [首次变化与直连握手](OFFICE_RETRY_CLOCK.md) · [拖动与首次等待](OFFICE_BURSTS.md) · [全尺寸与交互代价](OFFICE_RESOLUTION.md) · [首屏、连接与办公操作](OFFICE_STARTUP.md) · [试用版对照](PREVIEW.md) · [发送端吞吐窗口](ACK_WINDOW.md) · [暂停与静止恢复](ACTIVITY_AND_RECOVERY.md) · [无损组帧与填充](PACKET_CONTINUITY.md) · [H.264 时间层与单包丢失](TIME_LAYERS.md) · [变化帧成本与纠错跨度](COST_AND_REPAIR.md) · [首次往返、纠错与同版复跑](STARTUP_FEC.md) · [大帧之后的画质与 10 倍慢放](MOTION_QP.md) · [双帧显示与输入可见归因](DISPLAY.md) · [运动中升档成本](UPGRADE.md) · [零容量窗口](LIMITS.md) · [发送端恢复与补包](SENDER.md) · [首次缺口反馈与像素覆盖](COALESCE.md) · [乱序、反馈与发送停顿](ORDER.md) · [共享链路与反馈格式](SHARED.md) · [反馈纠错和发包窗口](PROTECTION.md) · [RFC 8888 与办公显示](FEEDBACK.md) · [丢包反馈与纠错](WIRE.md) · [逐帧定位](PACKETS.md) · [传输、开编和断网分析](TRANSPORT.md) · [交互延迟和首屏](LATENCY.md) · [运动调度实测](MOTION.md) · [首轮交互分析](FLOW.md) · [已归档产品基准索引](baseline-index.tsv)

分支上已归档前 2,460 个不同任务，7 项通过，2,423 项失败，30 项未知。微软 1 项通过、962 项失败，4G 306 项失败、24 项未知，5G 198 项失败、6 项未知。其他组六项通过均为 big-screen-start、real-drop 和 light-minute 的直连与中继回放。微软通过的第一个任务是 ms24-01214、720p30、50 ms 的中继回放（990459f9），没有输入操作。同轨迹其余五项失败。全量尚未结束。首批 24 项在 logs，其后按 32 项分块，本次收尾另有 02457-02460 四项尾卷。每块有独立 SHA256SUMS、封印和收据索引。用下方相同方法将整块按卷号顺序拼接后解压。解包目录以 runs/任务键 保存，禁止覆盖重跑结果。各试验与复跑数据单列，不计入此索引。

[工作窗口收尾和新增文字场景](WINDOW_CLOSE.md) · [逐项像素与节奏指标](product-text-02273-02460.tsv)

候选提交 `8ccd2a3038ee45ce6e55ceb09c90a7dd506deba8`，前身 `refactor/office30-control` 的 `a96e048cc40df116fff6169a3b83eb5e5d4b522c`，画质参考 `v1-codex` 的 `98a4470c342ea6c07c428c08ea153a5b886dea65`。保留 v1 原有归档，此轮未做同条件画质等价验证。基于 WebRTC M159 Stable `e4a7ca72d35873b589b3b5cb85bb016c60b2534d`，Linux x86_64 真实 PeerConnection 和 H.264，仿真 SDK 和产品 SDK 独立构建。保留已有中继，网络仿真按两段建模。

**本包 0/24 通过。** 全量队列按 Microsoft、4G、5G 和其他四组轮转，取最先完成的 24 项，包含每组首个世界的直连和中继、回放和像素标记及文字三模式。无筛选，不能推算全量通过率。已逐份核验收据。[明细](sample.tsv)的 key 对应 runs 子目录。清单封印 `b2008593ace809f75c7f599e5cc5044dac1ca952fc06daed6a3d6773febb85d9`，共 48,186 项，另有 923 条适配或独立证据要求，详见包内 uncovered.json。复用已核验收据时核对任务、封印和二进制身份。更换候选版本需单独存放。

|首个世界直连|回放稳态 FPS|回放间隔 P95 / P99 ms|标记模式可见输入 P95 ms|可见 / 发出，合计 16 相位|
|---|---:|---:|---:|---:|
|微软 ms-02560/0|25.069|50 / 183.333|445.834|1008 / 1440|
|UCC 4G car-3/0|7.239|116.667 / 150|493.751|688 / 1440|
|5Gophers walking/0|25.034|50 / 66.667|287.501|957 / 1440|
|office-lan|30.000|33.334 / 33.334|17.709|2416 / 2416|

只在已识别输入上计算可见延迟。像素标记会改变内容，表中两种模式的指标各自独立。显示按 60 Hz 的 16 个相位推算。物理编解码耗时单列，未加入虚拟时钟。LAN 在有些相位仍超出切换期限，30 FPS 不足以判定整体达标。文字检查使用限定字库，不能替代完整文字可读性结论。零物理丢包仍可能发生乱序。

## 使用已有日志

在仓库根执行以下命令，提取到空目录。分卷上限 12 MiB，zstd -19，当前一卷。包含本批 raw、收据、清单、SDK 标识、测试及服务压力结果。无须重跑原基准。

```sh
dir=benchmarks/office/webrtc-8ccd2a3/logs
python3 -IB scripts/webrtc/archive.py "$dir"
mkdir -p work/webrtc-8ccd2a3
cat "$dir"/logs.tar.zst.part* | tar --zstd -xf - -C work/webrtc-8ccd2a3
```

见[仿真说明](../../../docs/webrtc/SIMULATION.md)。本包只为首批快照，单独解包不含完整输入仓库，也不能用作全量放行证明。
