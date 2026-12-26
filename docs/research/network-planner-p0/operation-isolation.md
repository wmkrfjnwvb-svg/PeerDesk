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

## T26 固定 A3 复跑与独立换窗检查

接续[尾片修复](operation-uplink.md)，用 `7a35f5b` 构建仿真器 `8e876a94`，策略为 T25 追加 `burst-tail`。先跑拥挤 Wi-Fi，再跑包含它的 20 条相似场景，最后跑完全部 430 条 A3。前 20 条在本机各自开关重跑，验证了历史指标与输出。余下 410 条的 T26 新跑帧表、阶段表均与 T25 存档的两个 SHA-256 相同，直接使用同内容复算指标。未将这 410 条标为本机双跑。用独立目录执行 --verify，7 份输出摘要一致。

| 检查 | 结果 |
|---|---|
| 同一输入下的变化 | 429 条完全一致。仅拥挤 Wi-Fi 第 502 帧提前 10.383 ms，源变等待 209.573 → 199.190 ms |
| 逐幅配对 | 194,311 幅，提前 1 幅。变晚、降质、丢失均为 0 |
| 总冻结和发送量 | 4,033 → 4,032，均发送 626,544,533 字节。没有链路的最大间隔增加 |
| 绝对质量 | 1 条无画面。429 条已显示链路中 194 条亮度 P10 低于 43 dB |
| 绝对延迟 | 344 条采集 P95、371 条源变 P95 超 60 ms。206,830 次源变中 914 次未响应。没有输入上行，不能验收操作 P95 |

[逐场配对](evidence/t26-a3.csv.gz) · [基线来源](evidence/t26-a3-sources.csv.gz) · [本机双跑](evidence/t26-a3-local.csv.gz) · [汇总与首处变化](evidence/t26-a3-summary.json)。本目录运行 `python3 -B a3_replay.py OUT --binary SIM --population-bin GEN --size 430 --jobs 2`，SIM 与 GEN 是按 [full.md](full.md) 构建的 desktop_metrics 和 population。用全新 OUT，或用相同程序继续原目录。加 --verify 从现有输出复算。退出 0 只表示有改善且相对门槛通过。

A3 相对检查通过后，按前述流程单独验证换窗。这里的 versions 是 T25 对 T26，policy 是同一个 T26 程序开关 burst-tail。[换窗摘要](evidence/t26-switch.csv) · [原始对照](evidence/t26-switch.tar.gz)。跨版本第一对第 2 帧均在 640.015 ms 启动，解码 89.297 → 93.724 ms，显示晚 4.427 ms，第 1→2 帧间隔也增加 4.427 ms。第二对第 2 帧显示提前 21.324 ms，第 2→3 帧间隔却增加同样数值。其余两对及同程序开关 4 对输出相同。8 次候选中 7 次最大间隔为 490.373 ms，超过历史 T20 的 479.745 ms。历史只有该项摘要，未借此推定逐帧成因。

T26 继续关闭。两次跨版本失败均从解码计费开始。尚未隔离墙钟变化的来源，停止扩大到其余桌面和 RFC 多流。T25、T26 记录不能相互替代。
