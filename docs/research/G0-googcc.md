# G0：网络控制器整体换成 GoogCC（2026-11-29 起，主会话）

产品负责人 11-29 定：“替换成 GoogCC 框架，有问题就解决问题。”我们的 GoogCC 实现在 `crates/core/src/cc/`（`EstimatorKind::GccV1`）。
以前它在 8 条轨迹上冻结 59 次，经典算法只有 18 次（旧量尺，`L-framework.md:245`），原因没查清。这份记录换的过程：
先量、找根因、修，修到门槛不低于经典算法再设成默认。

## 1. WebRTC 对屏幕内容的默认参数（主会话读原文，**已核实**）

屏幕内容（CRD 的视频源 `is_screencast() = true`）走的是下面这组，不是视频通话那组。

| 项 | 屏幕内容的默认值 | 原文 | 我们的 `cc/` 现在 |
|---|---|---|---|
| 节奏倍数 | 1.0 倍目标码率（有发送端反馈的视频通话是 1.1 倍，没有反馈时 2.5 倍） | `rtc_base/experiments/alr_experiment.cc:25`（`"1.0,2875,80,40,-60,3"`，默认打开，`:52-56`）；`video_send_stream_impl.cc:161-167`；`goog_cc_network_control.cc:56-59,671-674` | 待对 |
| 节奏器排队上限 | 2875 ms | 同上，`video_send_stream_impl.cc:450-455` | 待对 |
| 应用受限判定 | 发送低于估计的 80%；预算到 40% 进、到 −60% 出。GoogCC 的 `AlrDetector` 先读这个实验（`alr_detector.cc:30-53`），所以所有流都用这组 | 同上 | **G0-1 已改**（原来 65%、80% 进、50% 出，是老默认值） |
| 应用受限时的周期探测 | 打开；5 秒一次，探到估计的 2 倍 | `video_send_stream_impl.cc:458`；`probe_controller.cc:96-97` | 有（`cc/probe.rs`） |
| 拥塞窗口反压 | 默认打开：窗口 = 350 ms 的量，最低 30 kbps，**窗口满了丢帧，不降码率** | `rtc_base/experiments/rate_control_settings.cc:32-33,87-88` | 没有 |
| 降级偏好 | 保分辨率；按 QP、按带宽的画质缩放都不开；只有 CPU 过载要求降帧率 | `video/adaptation/video_stream_encoder_resource_manager.cc:72-80` | 帧率调节还按“装不进预算”降档 |
| 零赫兹（静止时重复帧、变化帧压一个帧间隔） | WebRTC 屏幕共享开；CRD 不用（自己的采集节奏和编码包装） | `video/frame_cadence_adapter.cc:520`；`chrome-remote-desktop.md` | 照 CRD，不用 |

## 2. 量（What）

基线：`queue-head` 751e45e（2026-11-29），`PEERDESK_SEEDS=12 microsoft_traces`，各 144 次：

| | 冻结 | 最长等待 平均 / 最大 | 停下后没变清晰 | 停下后最差 PSNR |
|---|---|---|---|---|
| 经典算法（v1） | 396 | 412 / 1673 ms | 109 | 26.0 dB |
| GoogCC（gcc） | 828 | 577 / 1689 ms | 144 | 23.6 dB |

差得最多的是随机丢包的轨迹：ms-02560（8 Mbps、约 12% 丢包）每次 0.25 → 4.3 次冻结，ms-09235 0.33 → 5.7，ms-05719 0 → 3.5。
GoogCC 的“真实队列 > 30 ms”时间反而只有经典的一半（371 秒对 699 秒）：冻结不是排队造成的。

## 3. 根因（Why）和修法（How）

### G0-1 整场不探测，码率卡在起步值（**已核实**，ms-02560 逐份反馈）
- What：ms-02560 链路 8 Mbps，GoogCC 一整场目标码率 1.10 Mbps；已确认速率 360–570 kbps；一次探测都没发
  （加临时打印确认：`take_probes` 一次都没产出）。
- Why：
  1. AIMD 升码率不超过“已确认速率 × 1.5 + 10 kbps”（照 WebRTC，`aimd.rs`）；发送端自己发得少（应用受限）时，
     码率只能靠探测往上走。
  2. 起步探测：`GccV1.probe_at_start` 写死成 `false`、从没被打开（`estimator.rs`）；发送端自己的起步探测
     只给经典算法（`set_start_probe` 要求 `wants_idle_probe()`，GoogCC 返回 false）。两边都不探。
  3. 应用受限的定期探测：门限照的是 WebRTC 的老默认值 65 / 80 / 50。丢包的链路上纠错和重传把发送量撑到估计的六七成，
     判不成应用受限，定期探测也不发。WebRTC 现在的默认值是 80 / 40 / −60（第 1 节）。
- How：
  - 起步探测照 WebRTC（3 倍、6 倍，达到七成翻倍接着探），**什么时候开始**保留我们的规则：第一个关键帧送到、
    送达速度是起步码率 2 倍以上才探，2 秒没送到就不探（T7 的数据：先探再出画面，窄带卡顿 76 → 130）。
    `MediaSender::key_delivered` → `RateEstimator::start_probing` → `Gcc::start_probing`。
  - 应用受限门限改成 WebRTC 现在的 80 / 40 / −60（只给 GoogCC；经典算法保留它一直用的那组，换掉经典算法时删）。
- 单条验证（ms-02560，3 个种子）：探到 6.0 → 7.5 Mbps（第一个关键帧后 0.3 秒内），之后 7–9 Mbps，应用受限时每 5 秒探一次；
  冻结每次 5 → 1–2 次（经典 0–1），停下后 PSNR 33 → 43 dB，“没变清晰” → 30–35 ms 变清晰。
- 144 次：（在跑）
