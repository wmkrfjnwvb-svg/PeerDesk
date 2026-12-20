# 运行身份

| 对照 | 输入分支 | 实际执行提交 |
|---|---|---|
| v1 | v1-codex | [98a4470](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/98a4470c342ea6c07c428c08ea153a5b886dea65) |
| current | perf/office-motion-delivery | [fc80f0b](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/fc80f0b9d21da5625a1d5beaf4a862dc43d7f620) |

两次 checkout 都是干净、固定的独立工作树，独立目标目录。执行前以远端分支名核对 HEAD。基准分支 `bench/office30-v1-vs-fc80f0b` 基于后者，新增归档、离线分析与文档，不改变被测代码。

- Linux x86_64，Debian 13，容器 CPU 配额 4 核，内存上限 16 GiB。真实 OpenH264 软件编码解码，openh264-sys2 0.9.10。没有使用显卡或实物显示器。
- rustc 1.97.0 (2d8144b78 2026-07-07)，cargo 1.97.0 (c980f4866 2026-06-30)，相同锁文件与 release 参数。批量 runner 仅使用带 h264-link-service、h264-batch-confidence 和 h264-stationary-band 的构建，详情见 [REPLAY.md](REPLAY.md)。两个分支的编译和仿真部分并行，墙钟时间不能用于性能排名。
- 两个 Cargo.lock SHA-256 均为 `03c8dbaaddb8b3b060c1ffa13db1121d81b2b9cf5ebac7dc6c321af7dbb123a6`。
- v1 batch SHA-256 为 `d5c55bae4e84ca00bee638ebbb8b83292da314a3110685a6f6669230f447817d`。
- current batch SHA-256 为 `368f06fc0e3df4e2b3abe095db567288da813e0d411767b41eaedace0998a557`。
- 输入摘要见 [ms144](inputs/ms144.sha256) 和[其他世界](inputs/worlds.sha256)，分别在仓库根与生成输入目录验证。接入场景取 [population](../../../crates/e2e/population/population.txt) 的全部格子，每格一个种子，清单哈希 `f4715d52504e37a7`。生成器采用 fc80f0b。办公扩展仅选择 [MMSys 的 office 子集](inputs/office20.csv)。不包含通用高刷、WAN 其他工作负载或全源数据库的所有种子。
- 两个分支都保留自身原始入口。原生办公调度与硬件测试包的差异详见[架构评审](DESIGN.md)。在工作树中临时插入调度开关、替换编码器或应用上轮未提交测试，均会改变本次对照的身份，本次未做这些操作。
