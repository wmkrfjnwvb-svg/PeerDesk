# L3：解码失败以后要关键帧（照 WebRTC `keyframe_required_`），2026-11-29

计划见 `X-align-plan.md` 第 3 节“整体框架”的 L3，依据 `webrtc-framework-audit.md`。

## What：改前
- 控制端的解码在解码线程上。派给解码线程的帧当场算送达（`on_datagram_deferred`），解码失败只记一笔（`decode_failed`）。
- 发送端因此不知道出了问题。画面一动，下一帧接不上、算没送达，发送端才出关键帧；**画面停着就一直停在坏的那一帧上**。
- 仿真（L0.5，往返 30 ms、10 Mbps，停下后补清晰的最后一帧解失败）：一直到会话结束（2.5 秒）都没有关键帧，关键帧数 2 → 2。

## How：照 WebRTC
`video/video_receive_stream2.cc:1060-1097`（`HandleEncodedFrameOnDecodeQueue`：解码失败置 `keyframe_required`、马上要），
`:1187-1227`（`HandleKeyFrameGeneration`、`IsReceivingKeyFrame`），`:1024-1058`（超时再要、5 秒没包不要），
`video_receive_stream2.h:74`（`kMaxWaitForKeyFrame` = 200 ms）。

- **接收端**（`MediaReceiver`，状态 `KeyWait`）：
  - 进：解码失败（解码线程的 `decode_failed`，或一步式接口里的解码出错）。已经在等就接着等，不重新计时。
  - 要：马上要一次；之后每 200 ms 再要。正在收关键帧的分片（200 ms 内收到过）时先不要；5 秒没收到任何画面包时不要（有包来了接着要）。
  - 出口：又解出一帧（解码线程失败以后只接受能独立解的帧，解出来就是恢复了）。记下恢复用了多久。
  - 时限（WebRTC 没有）：要满 25 次（约 5 秒）还没解出来，放弃这一轮、记“放弃”，之后靠“帧没送达，发送端出关键帧”的老路。
  - 请求走反馈：重传请求列表里的一项，帧号 0、分片序号 `KEYFRAME`（0xFFFE），排在最前面。老版本发送端带进度标记时当成帧 0 的进度
    （没有帧 0，马上扔掉），不带时当成越界分片忽略，不用协商。判断在 20 ms 的反馈节拍上做，所以“马上”是 20 ms 之内。
- **发送端**：收到请求，下一帧编关键帧（画面停着也编）。已经有关键帧在路上、还没确认时不再出一个：接收端 200 ms 以后还没解出来会再要，
  那时这个关键帧已经有了结论。
- **计数**：接收端 `key_waits`、`key_requests`、`key_gave_up`、`key_recovery_us_max`；发送端 `key_requests`、`key_requests_ignored`；
  控制端每秒的日志里有“要关键帧 N 次”。

## 数据
- e2e `a_decode_failure_on_a_still_screen_recovers_with_a_keyframe`（L0.5，往返 30 ms、10 Mbps）：要关键帧 1 次，**117 ms 恢复**，关键帧 2 → 3。
  把请求关掉（临时改动）同一个场景：不恢复，关键帧 2 → 2。
- 单元测试：马上要、200 ms 之内不再要、正在收关键帧时不要、5 秒没包不要、要满 25 次放弃、放弃后再失败重新开始一轮、
  一步式接口同样要；发送端下一帧编关键帧、关键帧在路上时不再出。
