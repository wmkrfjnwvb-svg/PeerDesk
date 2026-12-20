# 历史办公问题与 26 个短场景

这些场景只检验历史症状对应的压力条件。每场用合成桌面、1920×1080、30 Hz、软件 H.264、同一办公策略和 3.2 秒静止尾段，总长 5.3–6.8 秒。观察首个新状态、运动中有效帧间隔、最后细化质量和恢复时间。每场的动作、带宽、延迟、抖动和服务时间均为实验输入。真实日志没有提供原桌面内容，无法逐像素回放或断定用户意图。

在仓库根目录生成，输出目录应为新目录或空目录。以下批跑命令要求所用候选 batch 支持 `--office30`。旧版 v1 使用自己的 batch 并去掉该开关，输入完全相同。运行时保留两端版本和构建配置。

```sh
python3 -B scripts/office30/test_seeds.py
python3 -B scripts/office30/seeds.py --out history
python3 -B scripts/office30/run.py --baseline "$V1_BATCH" --baseline-id 98a4470 --candidate "$BATCH" --candidate-id "$(git rev-parse HEAD)" --out results
```

`history/worlds/` 仅含 world。旁边的 `manifest.csv` 列出名称、问题、来源代号、帧数、随机种子与世界文件 SHA-256。SHA-256 和 batch 内部的世界哈希使用不同口径。表中场景名省略前缀 `hist-`。

|来源|历史证据|场景和可核对的变化|
|---|---|---|
|W1、O1|[静止后重新操作](../../docs/research/data/user-logs/2026-11-27-mac-host-wifi/README.md)曾短暂降至 100 kbps。[点击与切窗](../../docs/roadmap/office-candidate.md)还涉及采集序号|wake、wake-spike 比较空闲后切窗与延迟尖峰。light 用指针和打字模拟轻负载|
|O2|[首屏与起探](../../docs/HANDOFF.md)有估计值停在 1 Mbps、两轮退出和缺报问题|start、start-low 在 25 和 2 Mbps 持续微动后切窗。route 在动作中改变链路再恢复。只测传输及画面，首屏 UI 放行和实际切路另测|
|M1、M2|[旧版大帧和三版开合](../../docs/roadmap/evidence/2026-12-19/office/delivery/final/README.md)中 66 对在途等待超过 40 ms，其中 61 对前帧至少 100,000 字节。[滚动后开合](../../docs/roadmap/evidence/2026-12-19/office/delivery/README.md)仍有掉帧|lan、cross 交替拖滚后切窗再拖动。scroll-lan、scroll-cross 滚动后切窗，再拖滚。v1 不支持 minimizing，切窗只能首次打开弹窗。四场仅代替大变化前后的运动压力，无法检验连续缩窗、最大化或 A→B→A 语义|
|S1|[Wi-Fi 降速切窗](../../docs/roadmap/evidence/2026-12-19/office/switch/README.md)的种子 2、7 末幅 PSNR 回退|drag 对 step、step-control 对 step-alt。恒速 40 与 40→6→40 Mbps 对照，随机丢包为零。recovery 在持续动作中经历同样的容量变化。帧率和网络模型与历史原世界有差异|
|A、X1|下方 12 月索引中两端耗时、组帧、排队及传输事件|work 是局域网对照。wan 是跨网对照。以 wan 为基准，rtt、rate、loss、batch 分别只改基础时延、容量、独立丢包和批量交付|
|W2、W3、N1|[跨屏全屏](../../docs/research/data/user-logs/2026-11-27b-mac-host-wifi-fullscreen/README.md)有 35–60 ms 解码。[QSV 无进展后回退](../../docs/research/data/user-logs/2026-11-27c-win-lan-intel-qsv/README.md)涉及 GPU 读回。[Mac 解码](../../docs/research/M-mac-decode.md)涉及像素转换|相对 work，encode 将编码模型中位数从 7 增至 45 ms。decode-mid、decode 设置解码服务下限 33、45 ms。跨屏动作只用 drag 近似。硬编停滞和系统渲染另测|
|N2、J1、R1|[4G 请求与重发](../../docs/research/data/real-4g-mac-2026-11-28-per-second.txt)、[5G 抖动](../../docs/research/data/repro-5g-jitter/README.md)、[确认超时](../../docs/roadmap/evidence/2026-12-13/scale-trigger/README.md)及[重传预算](../../docs/roadmap/evidence/2026-12-16/adaptive/README.md)|batch 与 loss 拆开成批到达和随机丢包。jitter 用对称抖动检查停手补清。refine 相对 wake 全程加入 3% 随机丢包，不定向抹去特定确认。原 4G、5G、微软轨迹和标准集仍须单独核验|

## 来源覆盖与去重

- **A** 对应归档分支 `a26acd9` 的[公开摘要](https://github.com/wmkrfjnwvb-svg/PeerDesk/tree/a26acd98ba30985be2b25ad8ff8935e753c6493f/benchmarks/office/2026-12-19)。[索引](seeds/index.csv)保留 A01–A17 首次出现包、所属包集合及总份数。A14 全重复。687 份录制按归档去重为 585 份，含 357 份发送侧和 228 份接收侧。603 份文本去重为 581 份，532 条方向序列加 239 个孤立样本共涉及 536 份文本。45 份缺匹配统计，1 份录制未完成，仅索引。另有三个超限附件（logs (2)、12 月 15 和 16 日整包）未入库。不可据此断言相应日期没有数据。
- **X1** 为补充批次 `6647800` 的[数值摘要](seeds/extra.csv)。22 份录制按内容去重为 17 份。发送按相对时刻、帧号、字节数，接收按相对时刻、帧号、解码时长，整段序列比对归档，9 份匹配 P0001–P0009。其余 7 份发送、1 份接收单列 X01–X08，按事件数排序。large_frames 统计至少 100,000 字节的所有发送帧，P95 取正值最近秩。16 份文本中 8 份包含归档序列 1–8 的帧数、画面码率、RTT 片段，存在跨文件重叠。其余 8 份按文件列为 Y01–Y08，样本可能跨会话，不做双端拼接或独立会话计数。空值为缺测。补充表为离线摘要，不发布原文和私有映射。
- **N1、W1–W3** 的[旧文本索引](seeds/legacy.csv)来自[11 月归档](../../docs/research/data/real-logs/README.md)实际读出的 37 份普通日志及 user-logs 下 6 份 gzip 文本。按方向、帧数、画面码率、RTT 全序列得到 36 组，6 份均有对应组。旧归档实际读得 81 个普通文件，另含 36 份旧录制、2 份未完成、6 份其他诊断文件，未将它们作为新的仿真会话。旧归档说明写的 127 与普通文件数不同。
- `cases` 指向压力测试建议。P 行 samples 为发送帧或接收事件数，L 行为统计行数。默认 work，RTT ≥80 ms、编码 ≥33 ms、接收间隔 ≥250 ms 分别标记 rtt、encode、wake。文本看任一采样，录制看相应 P95。录制网络排队 P95 ≥40 ms 或有拥塞事件标记 rate，QUIC 有丢失记录标记 loss，解码 P95 ≥25/33 ms 标记 decode-mid/decode，收齐 P95 ≥80 ms 标记 batch。对端阶段反馈有排队 ≥40 ms 或服务 ≥33 ms 加 decode，组帧 ≥80 ms 加 batch。索引只做分流，间隔可来自静止，重传不能证明随机损失，吞吐和目标码率不能证明链路容量。不同批次的短号、文本和录制不可相加当作实际用户数。

用归档解出的 metrics 目录和仓库自带旧日志复核两张公开索引。仅需 Python 3.10+ 标准库。

```sh
python3 -B scripts/office30/seeds/index.py /path/to/metrics | diff - scripts/office30/seeds/index.csv
python3 -B scripts/office30/seeds/legacy.py | diff - scripts/office30/seeds/legacy.csv
```

**另行验收**　打洞、IPv6、中继鉴权与重试需要真实网络或协议夹具。剪贴板切窗是否触发正文请求需双端剪贴板事件，归档没有对应阶段，不可认定触发或修复。实体屏幕刷新、输入顺序、权限、手机手势、截图点击、硬件编码异步丢帧与降级均不在 world 模型内。
