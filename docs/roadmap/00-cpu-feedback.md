# 00　等待首帧确认时的 CPU 采样

2026-12-12。基于 `d5f896818ca896c1df602b47494fb2427551ae71`，修复提交 `adf099b415a1b8f5347ae36809d792fc5aa99743`。

## 故障与定位

开启 `clear-start` 时，[编码调节回放](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/adf099b415a1b8f5347ae36809d792fc5aa99743/crates/e2e/src/session/tests/encode_governor_tests.rs) 中的持续软件过载和任务计时快照两项都未降档。用相同断言复现 2 项失败、1 项通过。场景使用 320×240 指针变化、30 fps、210 个源帧，真实软件 H.264 编解码，编码服务时间用中位数 150 ms 的模型。以下均为仿真时间，不能作为硬件实测。

任务完成时 [Pair::release_encoded](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/adf099b415a1b8f5347ae36809d792fc5aa99743/crates/e2e/src/session.rs) 已正确使用任务保存的计时和硬件标记。被控端 [host.rs](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/adf099b415a1b8f5347ae36809d792fc5aa99743/crates/net/src/host.rs) 和回放均在 `finish_frame` 前提交扣除 GPU 等待的忙时。统一的 [CpuOveruse](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/adf099b415a1b8f5347ae36809d792fc5aa99743/crates/core/src/cpu.rs) 用编码耗时之和除以开编间隔之和。第一次检查需至少一对开编时间。问题出在这第一对的间隔。

|仿真时刻 μs|观察|
|---|---|
|0 → 112650|首帧编码服务，输出 13005 B|
|133332、166665、199998、233331|均有变化待编，编码器已空闲且已到下一拍，关键帧仍未确认。最后两次节奏器也已空闲|
|266664 → 425064|第二帧编码服务 158400 μs。旧算法的首个间隔为 266664 μs，包含网络等待，占用仅 59%|
|5455947|第二次检查的忙时与间隔之和分别为 4498950 和 5033283 μs，占用 89%。只有一次高占用，7 s 内未降档|

## 修改边界

在 [MediaSender::frame_gate](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/adf099b415a1b8f5347ae36809d792fc5aa99743/crates/core/src/media.rs) 已确认有帧要编、已到发送时间、被关键帧未确认拦下，且只发出过一帧时，通知 [FpsGovernor](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/adf099b415a1b8f5347ae36809d792fc5aa99743/crates/core/src/governor.rs) 重新取 CPU 采样起点。此刻只存在一个开编时刻，还没有一对有效间隔。下一次有输出的任务建立新起点。从 266664 到 433329 μs 的首个连续间隔为 166665 μs。第三个任务耗时 264150 μs，按既有公式该次占用为 158%。仍需后续整窗确认才能降档。

此分支对默认和实验模式一视同仁。未遇首帧确认阻塞时走原有路径。后续关键帧不会清掉过载次数或升档等待。没有修改硬件阈值、GPU 等待扣除、85% 软件阈值、连续两次及 5 秒检查周期，也不改变发送节拍、内容预算、关键帧传输和反馈算法。此次仅处理起步采样，未重新定义稳态受网络门控时的占用。

## 验证记录

- 在独立工作树用 rustc 单线程、缓存第三方依赖复现。临时观察副本只记录任务边界及门控条件。原 E2E 测试及其断言没有改动。
- [新增发送端回归](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/adf099b415a1b8f5347ae36809d792fc5aa99743/crates/core/src/media/tests/cpu_feedback.rs) 用受控任务时钟和真实发送端确认路径。先在旧实现确认仅首帧被拦下时持续软件负载断言失败。修复后对照无阻塞、首帧阻塞、后续关键帧阻塞、硬件及少量 CPU 忙时。核心 CPU、帧率调节及新发送端用例合计 21 项通过。
- 本树重新编译核心、媒体和 E2E，开启 `clear-start` 时原 `encode_governor_tests` 三项通过，包含任务快照、软件降帧、硬件与 GPU 等待保护、无输出和零服务时间。
- 单独编译默认媒体、默认 E2E，原三项也全部通过。三份改动过的 Rust 文件通过 rustfmt 检查。没有运行 Cargo 或全量基准，没有变更冻结基线。三项定向通过不能代替整个库或其他首图用例的验收。
