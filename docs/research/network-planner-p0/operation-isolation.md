# 换窗解码与同场操作复核 · 2026-12-26

从 `perf/unified-network-planner` 的 `7a35f5b` 接续。目标仍为 RTT 35–45 ms 每轮操作至可读首图 P95 ≤60 ms，每条已显示链路亮度 PSNR P10 ≥43 dB，逐幅、逐相、最大间隔及交付门槛照旧。下列换窗使用模拟网络，操作回环使用 Linux 实时时钟，两者分开报告。

## T25 换窗仍有晚帧

按[复现指南](full.md)重建的 5,527 份输入共 5,517 个世界，逐条输入 SHA-256 和时钟模式匹配 T20 索引。原工作区 T25 全量帧表和原始换窗解码记录未找回。仅 `user/cd192d2ff9fc7564` 包含异步解码。此前第 2 帧 736.652 → 774.508 ms 的回退保留，本次另立对照。

Linux x86_64，Rust 1.97.0，开发构建 opt-level 2、debug 0、关闭增量。初次共用构建目录时旧工作树命中较新产物，作废。分别在独立目标目录重建 core、media、net、e2e 并核对源路径。暂停编译和其他回放后，每次启动新进程，奇数对先对照后候选，偶数对反过来。程序摘要与输入摘要在各自 manifest。每对均检查 17 幅显示与解码就绪时刻逐幅相等。

| 对照 → 候选 | 组数 | 帧表和阶段表均一致 | 晚帧 | 降质 / 少交付 |
|---|---:|---:|---:|---:|
| T20 `43462b5` → T25 `0ce5579` | 4 | 3 | 1 | 0 / 0 |
| 同一 T25 程序关闭 → 开启 defer-probe | 4 | 4 | 0 | 0 / 0 |

跨版本第 2 对第 2 帧，采集 333.330 ms，入队及开始均为 640.015 ms。解码墙钟 18.293 → 57.958 ms。按[原有计费](../../../crates/e2e/src/decode_clock.rs)取墙钟和 50.013 ms 两者较大值，因此显示 690.028 → 697.973 ms。第 3 帧均在 1,180.401 ms 显示。最大间隔从 490.373 降至 482.428 ms，仍由这两帧构成。间隔变短与晚帧同时发生，逐幅门槛失败。余下 7 对的解码墙钟均未超过下限。

每次均发送 1,519,950 字节，亮度 P10 为 18.337104 dB，源变到显示 P95 为 525.159 ms。这一场固定单向传播已达 90 ms。此次可将首个影响显示的差别定位到解码计费。缺少旧轮原始时钟，无法认定它解释了历史 37.856 ms 回退，也无法把该差异归于调度策略。停止扩大 T25，未以新结果替换旧记录。下一步在同场记录解码线程 CPU、抢占和分配，与墙钟一同保留。

[八对摘要](evidence/t25-switch.csv) · [原始仿真表、时钟、清单及逐对门槛](evidence/t25-switch.tar.gz) · [解码核对脚本](decode_pair.py)

在本目录复核跨版本第二对。摘要从 1 编号，原始目录从 0 编号。命令按帧核对显示次数、顺序和实际时刻。要查看其他门槛，同时检查同目录的 `pair.csv`。

```bash
out=$(mktemp -d)
tar -xzf evidence/t25-switch.tar.gz -C "$out"
d="$out/versions/1"
k=user/cd192d2ff9fc7564
python3 -B decode_pair.py "$d/before/$k/decode.csv" "$d/after/$k/decode.csv" \
  --floor-us 50013 --frames "$d/before/$k/frames.csv" "$d/after/$k/frames.csv"
```

重新计时用 [T20 及 T25 策略](operation-probes.md)。在仓库根目录使用同一 `crates/e2e/bench/user-startup-2026-12-10/worlds/cd192d2ff9fc7564.world`，清除 PEERDESK_ESTIMATOR、PEERDESK_PACE_FACTOR 与 TILE_DROP，按 manifest 设置 PEERDESK_SIM_PLANNER。每次向新目录执行 `desktop_metrics --frames frames.csv --decode-log decode.csv 输入.world > phases.csv`，不加 --temporal。

## T30 反序未通过

[重建、逐笔数据与首个差别](evidence/t30-loopback/README.md) · [四轮汇总](evidence/t30-loopback/runs.csv)

独立树只应用 T30 累计补丁和路径标记。两端协商 B，开关仅控制 RGB 内联编码，对照侧已包含 T29。每轮 72 笔，画面载荷摘要逐笔一致，均交付 76 帧。正序对照到候选 P95 从 61.480 降至 59.903 ms，但有 23 笔变晚，第 2 笔在首次内联编码前读取就多用 2.012 ms。只对相同场次反序诊断，P95 从 59.276 升至 60.128 ms，超时 3 → 4，最大间隔 185.447 → 186.605 ms。第 12 笔读图多用 3.017 ms。两对都是后运行的一侧读图 P95 较低。

保留原门槛，不引入该补丁。只完成带追踪的合成回环，未扩大到无追踪验收。真实操作需新版本 Windows 控制 Mac 同场记录，可用[两端导出核对](operation-receive.md)定位首个累计超过 60 ms 的阶段。
