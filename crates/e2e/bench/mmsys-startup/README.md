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
