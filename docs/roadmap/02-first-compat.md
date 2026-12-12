# 02 首帧兼容性与重试

基线为 `c88c6fd`。审查范围是桌面会话、OpenH264、本机回解和仿真入口。未改变默认功能、首飞算法、仿真清晰门槛或界面设置。

## 开关、协商和版本

检查了工作区各包的 Cargo.toml 及全部 `ClearStart::negotiated` 调用。原先真实会话和仿真只依赖同一个媒体特性。在同一次工作区构建里，Cargo 会合并同一媒体依赖的特性，导致只选仿真也可能改变实际会话，反方向同样成立。

- 桌面包 `peerdesk/clear-start` 转发到 `peerdesk-net/clear-start`，后者启用软件支持和媒体实现。网络层的 `host::clear_start` 在每次握手后检查本包开关及 H.264 与 TRANSPORT_CC 交集，供普通收发双方各自调用。只启用媒体实现不会打开这条路径。
- `peerdesk-e2e/clear-start` 只转发到媒体实现。仿真在 `CodecKind::clear_start` 统一判断本包开关、真实 H.264 及没有独立实验参数。保留 `run_startup` 指定的 QP、节奏和编码档次，Tile、L0、L0.5 不套用真实编码策略。
- 两个开关均默认关闭。需要隔离试验时应指定包名。同次工作区构建中，使用不带包名的同名特性或 `--all-features` 可能同时选择两条路径。

| 普通画面连接 | 行为 |
| --- | --- |
| 旧端没有 TRANSPORT_CC | 继续由被控端准入逻辑拒绝，保留版本提示 |
| 有到达报告，缺少共同 H.264 | 保留块编码，不打开清晰首帧 |
| 双方有上述两项能力，仅一侧显式打开 | 仅发送侧打开时按原尺寸起步并采用 Windowed，接收侧仍按原协议报告。仅接收侧打开时额外保护早期报告，不改变发送侧首帧尺寸 |
| 原尺寸起步并收到显式尺寸上限 | 尊重上限。普通窗口尺寸和明确上限含义不同，后者在全分辨率策略下仍生效 |

没有新增能力位，对端具备这两项能力不能证明其也开启试验。独立回环接口 `net/src/host/startup.rs` 的 `serve_verified_startup` 仍要求回环地址、指定指纹、口令以及 STAGE_TIMING 等原条件，先验证 Baseline QP24 的实际码流与原图，再核对匹配的解码反馈。它与通常会话的可选策略分开，原 `net/tests/verified_startup.rs` 继续独立运行。

## 依据与修正

1. `media/src/lib.rs` 原先用软件后端尺寸判定是否新开。回解失败时软件后端已经更新了参考帧，尚未发布任何帧，同尺寸重交可能直接发送依赖被拒画面的增量帧。现在待验证且尚无输出时，重配软件后端并按关键帧处理。原尺寸 RGB 仍使用同一次采集的完整原图、单片独立 IDR、未舍入亮度 PSNR 至少 38 dB。失败不发布，普通会话按编码失败结束。
2. `net/src/host.rs` 收到采集结束时，尾帧原先丢弃了编码错误和分片错误。若唯一的首帧仍在编码，核验失败也可能记录成正常结束。现在 `finish_pending` 保留错误，编码线程提前关闭、编码或分片失败写入失败分类。硬件合法延后输出仍可为空。尾帧发送出错停止发送并返回原因，沿用普通发送的链路分类。`node::send_raw` 将过大数据报按丢包处理，`host_record::end_reason` 中失败优先于对端退出和断链，故不把所有链路错误都置为编码失败。没有新增发送给对端的错误消息。
3. `H264Encoder::hardware_result` 在硬件接收任务时已消费关键帧请求，`finish` 再清一次会抹掉硬件退役时刚提出的请求。硬件重试成功后若再次退回同尺寸软件编码器，软件还可能有先前留下的旧参考。现在记录上一帧的来源，在切回软件时强制一帧独立关键帧，随后恢复增量编码。硬件取回旧输出时也不会清掉新请求。
4. 本地核验只覆盖首个输出为原尺寸软件 RGB 的路径。硬件、GPU/NV12 读回、主动缩小的首图均不能据此声明已通过原图核验。本地过线也不能证明对端收到或屏幕已显示。尺寸超过现有 4096 单边、3840×2160 总像素或 8 MiB 载荷限制的原图不能通过核验。高分辨率、弱链路首帧等待时间及旧端实际体验待测。
5. 重连从 `net/src/viewer.rs` 重新向环境取得解码器并调用 `controller::run`，新建接收状态。被控端重新创建发送端和编码线程。特性判断不缓存上次能力，尺寸、重试和参考状态属于单个编码器。此结论来自调用路径审查，未验证各平台的显示层是否残留上次图像。

## 工作记录与待验

| 提交 | 回归范围 |
| --- | --- |
| `d576632` | 非法输出连续两次被拒，同尺寸换回正常软件编码器后独立回解 |
| `a44e2f6`、`1b67074` | 采集先结束、无输出、错误、线程关闭及分片超限 |
| `fc519ec` | 网络特性隔离、旧端组合、重建会话、GPU 采集及记录首帧的精确尺寸断言 |
| `8db805c` | 仿真特性隔离、模型后端和独立对照 |
| `b96edcc` | 模拟硬件连续非请求关键帧、分辨率切回后重开失败，软件恢复帧独立解码及后续增量帧 |
| `689b8d3` | 1280×800 原图限至 1152×720，拒绝按原尺寸验收，静止时解除上限恢复 |

本工作树执行了 rustfmt、差异检查和 TOML 静态检查。没有运行 Cargo、平台实机、物理显示测试或跨版本二进制互连。建议在独立集成构建目录运行以下检查，再用新旧端双向连接、重连、硬件切换和缩放上限核实首屏。

```sh
cargo test -p peerdesk-media --features clear-start --lib
cargo test -p peerdesk-net --lib --test loopback --test verified_startup
cargo test -p peerdesk-net --features clear-start --lib --test loopback --test verified_startup
cargo test -p peerdesk-net -p peerdesk-e2e --features peerdesk-e2e/clear-start --lib clear_start_requires
cargo test -p peerdesk-net -p peerdesk-e2e --features peerdesk-net/clear-start --lib only_real_h264_with_the_simulator
cargo test -p peerdesk-e2e --features clear-start --test verified_first_picture
```
