# 桌面 WebRTC 的版本与升级

## 版本来源

[WEBRTC.lock](../../crates/rtc/WEBRTC.lock) 是构建使用的版本清单。首次接入对应 Chrome 桌面 Stable M159。2026-12-21 核对 [Linux](https://chromiumdash.appspot.com/fetch_releases?channel=Stable&platform=Linux&num=1) 159.0.8154.112、[macOS](https://chromiumdash.appspot.com/fetch_releases?channel=Stable&platform=Mac&num=1) 和 [Windows](https://chromiumdash.appspot.com/fetch_releases?channel=Stable&platform=Windows&num=1) 159.0.8154.113 的 hashes.webrtc 均为 [e4a7ca72d35873b589b3b5cb85bb016c60b2534d](https://webrtc.googlesource.com/src/+/e4a7ca72d35873b589b3b5cb85bb016c60b2534d/)，与当时的 [refs/branch-heads/8154](https://webrtc.googlesource.com/src/+refs/branch-heads/8154) 相同。发布平台的版本尾号可以不同。链接中的分支和最新发行数据会变化，提交和树摘要保存在锁中。初稿使用的开发快照 917de3a 已撤换。

构建只用锁内提交。gclient 读取该提交原配的 DEPS，启动用的 depot_tools 也由这份 DEPS 决定。按提交分目录，禁止向已有人工作业的检出目录写入。PeerDesk 全部适配在 crates/rtc/native，构建时复制到独立目录 src/peerdesk，GN 使用 --root-target 进入此目录。上游 BUILD.gn、头文件、实现和许可证工具不打补丁。build.py 调用原生许可证工具时为 gn desc 传入同一入口。Cargo 不下载 WebRTC。

|边界|职责|换版本时复核|
|---|---|---|
|rtc_peer.cc|单向 H.264 PeerConnection、原生拥塞控制、收发、连接统计|工厂和线程生命周期、SDP 格式、候选时序、TWCC 与 RFC 8888 协商、统计单位|
|rtc_codec.cc|原生视频源、工厂、编码预算、时间戳、接受回调|kNative、缩放、异步输出和关键帧恢复。rtc_use_h264=false 关闭上游内置编码器，桌面仍选择自有 H.264 工厂和 WebRTC RTP 封装|
|rtc_relay.cc|自建 UDP 中继端口适配|Port、PortAllocator 和 Socket 的内部接口、连接销毁顺序、候选地址隔离、17 字节开销|
|peerdesk_rtc.h 与 src/native.rs|C ABI、内存所有权、构建身份|同步版本、类型宽度、释放顺序和回调语义。ABI 2 的 accepted 只表示编码结果被接收，实际发送看 frames_sent|
|Rust 业务层|授权、采集、内容策略、用户操作、QUIC 信令、大文件与诊断|禁止因升级恢复双重媒体流控，界面提交与实际显示分开测量|

## 日常构建

在仓库根目录使用本机的 Python 3.10+、git、Rust 工具链和相应平台的 Chromium 构建依赖。首次拉取包含大型工具链和多份依赖，给 work 和 out 准备独立空间。以 Linux 为例。

```sh
python3 scripts/webrtc/build.py --work ../rtc-work --out ../rtc-sdk --jobs 4
export PEERDESK_RTC_DIR="$(cd ../rtc-sdk && pwd)"
python3 scripts/webrtc/build.py --verify-sdk "$PEERDESK_RTC_DIR"
cargo build --locked -p peerdesk
```

调试时还要把目标架构的库目录放进运行时搜索路径，见 [.github/actions/webrtc](../../.github/actions/webrtc/action.yml)。正式包使用 scripts/package-*.sh，在指定平台构建，macOS 通用包分别传两次 --target 指定 aarch64-apple-darwin 和 x86_64-apple-darwin。SDK 按 Rust 目标分目录，内有版本锁、ABI、构建参数、源码与产物摘要、许可证和公告。Cargo 和打包均拒绝本地适配代码变更后遗留的旧 SDK，运行时在建会话前核对实际加载的库。摘要用于识别混装。发布仍须使用受信构建机和平台签名。

## 升级与回退

1. 先运行 `python3 scripts/webrtc/stable.py` 只看候选。三个桌面平台必须同支同提交，并与官方 branch-heads 一致。灰度发布不一致时保留原锁。工具同时检查[网络模块矩阵](network-matrix.tsv)各路径，移动或消失的文件须先确认实现去向。
2. 运行 `python3 scripts/webrtc/stable.py --update`，评审锁文件差异。若上游 C++ API 有变，集中替换适配文件与 GN 依赖。若 C ABI 有变，同时改头文件、Rust 映射与 build.rs。只换上游时无需改业务协议。上游内部 API 不保证跨版本不变。
3. 用空 work 目录重建各平台和仿真 SDK。缓存的主树身份和 DEPS 文件可复核，未逐仓验证缓存里的第三方工作副本，正式发布从干净目录开始。重新做实包协商、路径隐私、撤权、编解码和全部仿真验收。记录锁、适配提交、平台、原始日志与失败清单。不得以静态检查替代测试。
4. 以同一提交的程序、运行库、服务端协议和公告为一组发布或回退。新桌面端要求 RTC_H264。旧票据 tag 1 已拒绝，信令服务端和两端桌面客户端需协调升级。自动寻路遵守中继授权。仅中继模式禁止直探。常规直连默认用已核对的自建同 IP 探测服务，显式 PEERDESK_STUN 覆盖会向指定 STUN 服务披露网络地址。

## 仍需实测

M159 单独构建通常使用 TWCC，实际反馈方式以协商和包为准。自有中继外层有 17 字节头，合成 IPv4 候选会使原生路径成本相对实际外层每包少计 17 字节（IPv4）或 37 字节（IPv6）。保留真实 UDP 计数和网络层模拟。Windows 的 MF 静止末帧、macOS 硬件低预算首屏、跨平台动态装载及真实显示延迟都需单独验收。
