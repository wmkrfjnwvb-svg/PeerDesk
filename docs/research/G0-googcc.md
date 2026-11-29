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
| 应用受限判定 | 发送低于估计的 80%；预算到 40% 进、到 −60% 出 | 同上 | 65%、80% 进、50% 出（`cc/alr.rs`，视频通话那组） |
| 应用受限时的周期探测 | 打开；5 秒一次，探到估计的 2 倍 | `video_send_stream_impl.cc:458`；`probe_controller.cc:96-97` | 有（`cc/probe.rs`） |
| 拥塞窗口反压 | 默认打开：窗口 = 350 ms 的量，最低 30 kbps，**窗口满了丢帧，不降码率** | `rtc_base/experiments/rate_control_settings.cc:32-33,87-88` | 没有 |
| 降级偏好 | 保分辨率；按 QP、按带宽的画质缩放都不开；只有 CPU 过载要求降帧率 | `video/adaptation/video_stream_encoder_resource_manager.cc:72-80` | 帧率调节还按“装不进预算”降档 |
| 零赫兹（静止时重复帧、变化帧压一个帧间隔） | WebRTC 屏幕共享开；CRD 不用（自己的采集节奏和编码包装） | `video/frame_cadence_adapter.cc:520`；`chrome-remote-desktop.md` | 照 CRD，不用 |

## 2. 量（What）

基线：`queue-head`，`PEERDESK_SEEDS=12 microsoft_traces`，经典算法（`v1`）和 GoogCC（`gcc`）各 144 次。结果写在第 3 节。

## 3. 结果和根因

（进行中）
