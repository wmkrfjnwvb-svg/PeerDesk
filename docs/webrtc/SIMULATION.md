# 原生桌面仿真与验收记录

## 构建和启动

使用与[桌面端](UPGRADE.md)相同的 WebRTC 锁、同一批 GN 依赖及同一个 H.264 工厂。模拟库启用测试网络与虚拟时钟，拒绝创建真实套接字。桌面库没有模拟入口。以下 Linux 示例在仓库根目录执行。两个 SDK 的输出根相同，模拟动态库在其下独立的 simulation 子目录。首次还原须能从本地 Git 对象库读取交接里指定的两份历史提交。

```sh
python3 scripts/webrtc/build.py --simulation --work ../rtc-work --out ../rtc-sdk --jobs 4
export PEERDESK_RTC_DIR="$(cd ../rtc-sdk && pwd)"
target_triple=$(rustc -vV | sed -n 's/^host: //p')
export LD_LIBRARY_PATH="$PEERDESK_RTC_DIR/simulation/$target_triple${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
python3 scripts/webrtc/build.py --simulation --verify-sdk "$PEERDESK_RTC_DIR"
cargo build --locked --release -p peerdesk-e2e --example rtc_export
cargo build --locked --release -p peerdesk-e2e --features rtc-sim --bin rtc-world
python3 -IB scripts/webrtc/sim/suite.py prepare --out ../measure --export target/release/examples/rtc_export --bin target/release/rtc-world
python3 -IB scripts/webrtc/sim/suite.py run --out ../measure --bin target/release/rtc-world --jobs 2
python3 -IB scripts/webrtc/sim/suite.py verify --out ../measure
python3 scripts/webrtc/archive.py ../measure --pack ../measure-volumes
python3 scripts/webrtc/archive.py ../measure-volumes
```

设置 CARGO_TARGET_DIR 时替换以上 target 路径。使用 `--shard i/n` 分片时须在同一份冻结清单上合并完整结果。单场失败、未知、缺少文件、缺少世界、旧提交的结果、无证据的网络模式均不得放行。每个世界在独立进程中执行，以隔离 WebRTC 进程时钟。只有分卷 SHA-256、整体 SHA-256 和 zstd 完整性通过后才生成 READY。原始文件始终保留。无 SDK 的机器可以用 `PEERDESK_RTC_TYPECHECK=1 cargo check --locked -p peerdesk-e2e --features rtc-sim --all-targets` 查 Rust 类型，该模式禁止链接。

## 时间与比较边界

- 每个世界的 QUIC、授权流、ICE 和 DTLS 在理想虚拟网络完成建连后，从轨迹第一微秒计入办公过程。对应已经连上的远程办公。弱网首次建连、真实 NAT 穿透及链路切换期间重拨须单独验收。原生线程和加密数据报由 WebRTC 网络仿真器驱动。主控输入用 quinn-proto，控制轮询的最大量化为 1 ms。
- 用同一条真实媒体输出驱动 16 个等距初相位的 60 Hz 模拟屏幕。原图重放 replay 留存同源编号与显示节奏。marker 使用独立像素标记证明按键导致的变化，text 在办公背景上叠加文字，按相同总时长和网络另走输入序列。显示槽、输入、参考文字和新源分别留档。三种模式的结果不可相互替代。
- 网络模型保留种子、时变参数、交叉流、排队、抖动、断流和重排。分段中继的 A 侧含本端局域网、出口及公网，B 侧含对端出口与局域网。单段世界的第二跳透明。只收真实网络字节一次。初始空载往返由两个方向的传播参数求和，换路后仍须另算新基准。
- 媒体执行真实软件编解码。同步编解码消耗的宿主机时间与虚拟钟分列，不能用当前结果宣称硬件处理耗时或物理屏幕亮起延迟。场景里的虚拟编码耗时模型、设备超负荷和硬件测量需要另核实。
- 文字探针按固定候选字符集评分，另存未压缩参考。可读性和原有全屏 PSNR 不等价，v1 还没有同一文字素材的配对参考。原版世界、多人会话共享瓶颈、额外录制、完整实机日志以及无证据项目保留各自状态。单路通过无法代替多路。原场 33 秒零下行保留失败，恢复报告另列。
