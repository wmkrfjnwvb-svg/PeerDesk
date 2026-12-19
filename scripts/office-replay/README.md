# 办公延迟与画质回归

把自己的服务器和端侧日志放到本地只读目录。支持目录顶层或下一层的 zip、tar.gz，归档里可以有 pdsr、log 及其 gzip 文件。使用 Linux、Python 3.12、gzip 和仓库固定的 Rust 工具链，在仓库根目录执行。

```sh
bash scripts/office-replay/run.sh /path/to/archives target-history/office-first
bash scripts/office-replay/run.sh /path/to/archives target-history/office-next target-history/office-first/summary.json
```

输出目录必须是新目录。归档顺序和内部文件的顺序决定本地编号。加入新日志时另建基准。所有原始记录、路径、时间戳和映射表都留在本地，不上传到仓库。该工具只用于已检查的 PeerDesk 归档，遇到其他类型的文件会中止。首次运行需要安装依赖，已有缓存可设 CARGO_NET_OFFLINE=true。

## 日常复查

只读上次输出即可，先查 sessions.csv 里的解码、编码、排队、往返时间和重传，再按 seed 对照 paths.csv、gov.csv、display.csv。无需每次重放。check.py 的校验结果保存在 summary.json。只有在同一组输入上，覆盖数与各结果表摘要均相同才通过基准比较。主动修改策略后，逐项解释差异并保留旧基准。

- ingest.py 按解压后的内容和类型去重。index.csv 保存来源，未完成的 part 只索引。recordings.rs 调用产品解析器，提取帧、测量、传输、重发和接收结果，时间为单侧相对微秒。记录缺损或帧号断裂会阻止基准通过。
- stages.py 仅在同一归档、设备、时间、角色唯一对应时配入同一主机的反馈。至少三次采集时钟对齐，偏移极差不超过 20 微秒。remote.csv 保存对端组帧、解码排队、解码耗时与反馈年龄，不对异机时钟直接相减。
- govern.rs 固定历史帧大小和预算，用产品帧率调节器比较原策略、直接使用硬编 QP、带保护的新策略。使用采集至输出时间近似任务耗时，首发时间来自测量记录。历史数据没有完整的任务丢失、码率过期和编码器内部状态。降档次数及最低上限是决策对照，不能换算为实机帧率。
- simulate.py 与 segments.py 以 1200 字节为单位模拟接入和后续链路两段 FIFO，分别将瓶颈放在第一段或第二段，另加慢解码。假设速率、固定传播时间、丢包后等下一张关键帧都列在代码中。使用原帧序列，后续帧不随策略改变，不含真实重传或纠错闭环。接收端保持实测解码序列，以 25、30、60 帧投喂单解码器。display.py 只在记录标注已展示的样本中取每个刷新时刻最新一张，测试 15、25、30、60 Hz。不会用静止画面重复计帧，无法测量面板扫描耗时。
- series.py、mixed.py 导入可识别的定期统计。seconds.csv 对连续序列用 8 和 25 Mbps 测试积压，间断超过两秒会重置。isolated.csv 里的每条整机补充样本独立测试。码率是应用流量，不能直接推断可用带宽或具体哪一跳拥塞。
- 同一个连接两侧可能都有记录。各表分别统计，不累加为用户数、连接数或独立试验次数。测试结果禁止混用模拟值和实测值。

## 固定的运动输入

```sh
python3 scripts/office-replay/generate.py target-history/office-worlds < scripts/office-replay/worlds.json
(cd scripts/office-replay && python3 -B -m unittest discover)
```

worlds.json 的三组原分辨率输入参考实测尺寸、基础往返和解码量级，速率与抖动为假设。其余输入固定 1080p，逐档改变解码服务时间。生成器只写 world，需用支持这些场景的端到端研究程序运行。图像内容为合成办公动画，无法代替对用户原画或硬编画质的验收。

## 本轮预览记录

基线为 a184ee6。16 份归档按内容去重后有 350 份发送记录与 226 份接收记录，共 808,449 张发送帧、829,994 条接收记录。另有 524 组统计序列、239 条孤立样本和 1 个只索引的未完成文件。两端分段反馈可对齐到 6 份主机记录，共 3,651 条。其余记录缺少同一时基的配对数据，绝不填入臆测的解码性能。

在最新三组历史发送输入上，按原顺序固定帧大小、预算和服务时间重放。直接采信硬编码流 QP 只会触发 1 次降档，原策略触发 15 次。本版在网络排队、丢包、阶段反馈年龄、两端处理时间和接收队列均允许时，最多延后一次判断，触发了 12 次。Windows 直连记录的降档次数由 4 到 3，最低帧率上限由 15 到 20。这个对照无法证明设备已经多显示了几帧。

闭环对照在研究用 H.264 仿真中使用 OpenH264 编解码，以输出 QP 缺失模拟硬编接口，独立建模服务时间。响应为每次源变化等到第一张包含此变化或更新内容的画面的时间，不含物理键鼠或显示面板。组合场景中包含短暂的静止和输入间隔，报告整段有效新画面率。正常滚动、拖动两个场景各为 29.5 帧，1080p 每帧解码 33 或 40 毫秒的组合场景各为 24.7 帧。原尺寸组合场景仍为 20.5 到 22.3 帧。

在 1080p 每帧解码 67 毫秒的压力场景，响应 P95 从 2539.51 降至 419.15 毫秒，最大解码等待从 2615.23 降至 325.89 毫秒，两者均为 14.9 帧。旧策略窗口里 208 次源变化有 42 次未等到更新，新策略为 0。末图亮度 PSNR 由 13.632 到 43.482 dB，运动画面第 10 百分位由 42.425 降到 37.249 dB。两组实际可见帧集合不同，运动画质有风险。以上均非设备实测，不代表达到 v1-codex 画质或稳定 25 帧目标。

## 运动帧发送与回升复测

[仿真用例与配对结果](../../docs/roadmap/evidence/2026-12-19/office/burst/README.md)包含 7 组真机会话参数、8 组已有对照、6 组扩展网络、1 组延长收尾和 4 组新输入。可以先看表里的分场景指标，只对需要复核的用例重跑。原始日志留在本地。

`run.sh` 另存 `fit-events.csv`。按发送种子、帧号和本端时钟看 `guard` 何时换档，最后一列为 1 表示队列消退后提前恢复。单独重放时可执行 `govern 旧归档目录 新的事件文件.csv > 新的统计文件.csv`。回放采用历史固定帧和真实解码回报，无法还原所有码率过期、判丢通知、路由重置和无画面事件，也不会重新生成改变调度后的码流。实际客户端以 `office_burst_recovered` 和 `office_delivery_pace` 为准。

## 对比运动画面

两套 H.264 闭环仿真都要保留逐帧记录和解码完成记录。参见[原片发送与帧率恢复实验](../../docs/roadmap/evidence/2026-12-19/office/burst/README.md)的归档命令，使用一致的动作、输入画面生成器和链路种子。用 Python 3.10 及以上版本执行，默认接受未压缩的 CSV 和 .csv.gz。第一份归档是 A，第二份是 B。

```sh
python3 -B scripts/office-replay/motion.py target-history/burst-base target-history/burst-candidate \
  --display-hz 60 --deadline-ms 100 > target-history/office-motion.csv
python3 -B -m unittest discover -s scripts/office-replay
```

两侧场景集合默认必须相同。用 `--names s1 s2` 可以只核对选定名称。脚本检查场景、会话、编解码配置、种子、源变化时间、动作边界和解码对应关系。source_hash 是输入文件摘要，不能证实两套生成器逐像素一致。若更换渲染器，需另核对源图像。离线仿真不能代替真机显示测量。

- 先看 `scope=run`。连续滚动和拖动合并为 motion，连续最大化和最小化合并为 switch。phase 保留单个动作。捕获内容相同时只计第一次显示，静态补清不增加新画面数。
- `--display-hz 60` 在从零开始的理想 60 Hz 时钟上，每次只保留最近一张完成画面。省略时按仿真的显示时刻统计。两种模式都把同一时刻的多张输出合为最后一张。真实屏幕扫描和系统调度还会增加延迟。
- `ever` 计入动作结束后才首次显示的源变化，遗漏的画面不进入延迟分位数。`in_segment` 只计在段内显示的源变化。`timely` 还要求从源变化到显示不超过设定时限。100 ms 是测试用参数，可单独调整。间隔包含首尾空档，低频输入或静止时不据此判定卡顿。
- `win_min`、`win_max` 以及三个区间的占比按段内全部完整一秒滑窗计算。窗口左闭右开，起点按整数微秒枚举等价事件。不到一秒的动作留空。先看 `win_min` 和 `win_lt25_pct`，再看段平均 `timely_fps`、`gap95_ms` 和 `max_gap_ms`。
- 画质仅按两侧都显示的同源变化配对。`db10` 为亮度 PSNR 第十百分位，越大越好。`edge_mse90` 为强亮度边缘均方误差第九十百分位，越小越好。边缘含文字及其它轮廓。核实 `common` 和 `edge_common` 覆盖量，低覆盖不能推出整体画质。默认只比较双方及时帧，`ever_` 列同时纳入迟到帧。静止精修效果单独查原归档的末幅和恢复时间。

### 刷新相位与未配对的画质

```bash
python3 -B scripts/office-replay/motion.py 基线归档 候选归档 --display-hz 60 --display-phases 16 > target-history/office-phases.csv
```

- 一次读取已有归档，无需重新编码。把一帧刷新周期等分，依次把首次刷新移到每一个起点。相位为 `display_phase / display_steps`，零相位与普通 `--display-hz 60` 一致。对每组相位分别合并同次刷新之前完成的帧，再按内容变化去重。取 `scope=run` 的每个场景最小 `win_min`，并保留各场景的最大间隔。相位只是同一次运行的敏感性分析，不能当成多次独立实验。
- `a_all_`、`b_all_` 表示各自在该段采集、最终显示的新内容，包括未能及时显示、另一侧没有采集或显示的内容。一起看 `db10`、`db50`、`edge_count` 和 `edge_mse90`，防止只采到简单画面的版本占优。两边内容可以不同，单看分布不能判定同一幅画面的画质变化。与同源配对指标相冲突时须回到逐帧记录核查。

### 每次画面变化等在哪里

```bash
python3 -B scripts/office-replay/response.py 候选归档 --display-hz 60 > target-history/office-response.csv
```

仅适用于有解码时钟的 H.264 仿真归档。每次源变化一行，追到第一张覆盖该变化的显示帧。相同刷新内只有最后一张会显示。`exact` 表示确实显示了该源状态，`superseded` 表示已合并，直到看到更新状态才结束等待，`missing` 表示归档结束仍未覆盖。不同源变化可能共用同一帧和后半段耗时，不可用行数计算帧率。

`response_us` 等于八段微秒数之和。依次为等到采集、编码、等到首次交网、首次交网到可解码入队、排队、解码、发布和等待屏幕刷新。`transfer_us` 已含原片发送、网络传输、可能的修复、组帧和参考帧等待。`send_span_overlap_us` 为帧记录末次与首次交网之差，单列诊断，不能再相加。诊断仿真时用模型的解码服务时间，排除跑仿真的机器本身的 CPU 墙钟。`decision` 只表示源变化时那一次判断。没有输入事件的档案无法给出从点击到屏幕点亮的完整时间。

每次评审请同时看两种帧数。带 `visible_` 的字段计入在运动段内产生并在段内显示的全部不同源画面，包含超过响应期限的画面。原有 `win_min`、`gap95_ms`、`max_gap_ms` 只计及时画面。两组间隔都包含段首至第一张、最后一张至段尾。两项最长间隔相差很大时，用户可能看到了连续但滞后的画面。仅凭及时帧间隔无法判断屏幕冻结时间。段长不足一秒时，一秒窗口指标留空。

### 从服务器归档单独查办公调度

本轮[同源画质、网络变量和阶段耗时复核](../../docs/roadmap/evidence/2026-12-19/office/delivery/README.md)使用已有基准。接收新服务器归档后，可以只建索引和提取事件，跳过全量回放。已有对应输入的 index.csv 时，直接用同一目录执行最后一行。输出文件需使用新名字。

```bash
umask 077
export PEER_REPLAY_INPUT=/path/to/archives
export PEER_REPLAY_DIR=target-history/office-new
mkdir -m 700 "$PEER_REPLAY_DIR"
python3 -B scripts/office-replay/ingest.py
python3 -B scripts/office-replay/office_events.py "$PEER_REPLAY_INPUT" "$PEER_REPLAY_DIR" "$PEER_REPLAY_DIR/office.csv"
```

该表读服务器归档内已去重的端侧文本日志，只输出索引号、行号、相对日期时间差和六类事件的固定数值字段。elapsed_ms 相对于该文件首条时间可读的相应事件，调度决定可能在每秒汇总时才写入。不要以日志行的时间差计算帧间隔。需要更精确的时间时查看该端会话记录中的决定与逐帧时间。文字和会话记录包含的同一事件只算一次。

- 用 log、frame 和相邻的记录对齐 office_motion_step、office_delivery_pace 和 office_delivery_burst。只有初次选择短时加速才记该帧的 burst。用反馈年龄、在途、交付样本、解码队列、网络队列一起解释结果。静态画面帧率低很正常。
- 硬编调整请求 office_startup_qp、office_delayed_change 的 frame 对应 office_hw_output 的 input_frame，用 input_at_us 复核。后端按提交顺序返回，设备如静默丢弃任务则可能错位。尚未出现输出时不能认为请求生效。布尔值以 0 和 1 表示。None、缺测或不适用的字段留空，incomplete 表示有缺项、解析不了或字段重复。
- 旧版本没有这些事件时只有表头。服务器普通运行日志、未授权上传的设备、超出留存窗口的文件均可能缺数据。工具不会开启任何日志开关，不输出地址、设备标识或自由文本。索引及所有导出仍只留本地。
