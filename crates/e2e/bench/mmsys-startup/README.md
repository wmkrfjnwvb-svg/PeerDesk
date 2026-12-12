# MMSys 首图回放

Microsoft [ACM MMSys 2024 Bandwidth Estimation Challenge](https://github.com/microsoft/RL4BandwidthEstimationChallenge) 的 Azure 仿真通话，
Khairy 等，[arXiv:2403.06324](https://arxiv.org/abs/2403.06324)，[CC BY 4.0](https://creativecommons.org/licenses/by/4.0/)。
来源、许可和修改说明见[摘录目录](../../traces/mmsys24/README.md)及[第三方声明](../../../../THIRD_PARTY_NOTICES.md)。

保留开发集最初 10 秒的带宽与丢包率，使用名义每 60 ms 一次的采样间隔，合并相同段。RTT、抖动、帧率、桌面内容与耗时模型为 PeerDesk 添加的测试条件。

- `worlds.csv` 固定 75 个世界的身份和 SHA-256。用 `scripts/mmsys_worlds.py` 重建后，预算和配对工具会检查全集。
- `fixtures/8786b24ac08f10d7.world` 对应 ms24-01694。原首图未交付时发出独立静止探测，首次显示 3019.009 ms。用原始完整世界在测试里检查回执时序、首图像素和三秒上限。

```sh
cargo test --release --locked -p peerdesk-e2e --features clear-start --test startup_idle_probe
```

## 首批超发与迟到反馈

从原清单再固定 03729、04439、05536、05846、07647 五个开发样本。文件仍由同一生成器生成，完整十秒，SHA-256 与清单一致。原来的 52,974 字节首图在这五场均超过三秒。对照实验只允许从发端时钟、接收端到达报告、协商值和当次采集计算，不能读取网络真值。

```sh
cargo test --release --locked -p peerdesk-e2e --test arrival_clock
```

分别测相同载荷策略和发送前整幅回解的渐变色表。首幅 ≤3000 ms，首幅和静态 P10、末幅 ≥38 dB，首幅即清晰，无解码错误和明显模糊区间。该测试不替代 75 场、历史 144 场、四个用户世界和交互阶段的完整回归。

## 极低速后的恢复

同一清单中的 00859、02806、04305、04694，前三秒只有 750 字节的理想容量。使用独立的 `fluid-arrival-ramp` 组检查在途包跨速率变化后能发完。时间从媒体会话开始计，十秒观察期内验证实际首幅、静态 P10 和末幅达到 38 dB。这四场的三秒验收全部失败。该诊断不能代替原模型或三秒门槛。

```sh
cargo test --release --locked -p peerdesk-e2e --test fluid_recovery
```
