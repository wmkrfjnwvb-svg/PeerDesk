# PeerDesk 办公回放数据，2026-12-19

本批从 20 个附件中读入 **17 个原包**，共 91,731,316 字节。基于 `bad4197` 的回放工具生成，试包仍为 `df31459`。旧版实机数据与试包离线仿真分开统计。先看 [summary.json](summary.json) 和[每包覆盖表](coverage.csv)。指标可以直接查询，只有还原原始文件才需要口令。

**待补的 3 个附件** 为 `logs (2).tar.gz`、`2026-12-15.tar.gz` 和 `2026-12-16.tar.gz`，均超过此次附件工具 32 MiB 的单文件传输上限。下表不包括这三份，其他包内跨天的记录仍保留。补齐时保留 A01–A17 顺序，新增目录从 A18 起，合并去重后另存基准。

## 直接查数据

在本目录使用 Python 3.12 和 tar。默认校验不跑整套仿真。需要解出汇总表时另建目录。

```sh
python3 -B verify.py
mkdir -p /tmp/peerdesk-office-view
tar -xJf metrics.tar.xz -C /tmp/peerdesk-office-view
```

|要查的内容|压缩包内的文件|适用范围|
|---|---|---|
|输入与去重|metrics/sources.csv、coverage.csv|687 份录制去重后有 585 份，603 份日志去重后有 581 份。另有 1 份未完成录制仅索引。每个重复条目保留原包编号，first 为 1 才计一次。|
|每段编码、接收、队列、RTT 和重传|metrics/sessions.csv、remote.csv|357 份被控端记录、228 份控制端记录。发送帧 811,793，接收画面事件 830,594。remote 有 5,659 条对齐的阶段反馈。两端样本不一一配对。|
|网络路径与两端能力|metrics/paths.csv、display.csv|1,755 条路径或解码假设，912 组刷新假设。网络速率与耗时是仿真参数。|
|降档、回升与节拍|metrics/gov.csv、fit-events.csv|1,071 条调度策略对照，413 条档位变化。固定历史输入不能推断策略改变后的真实码流。|
|码率、帧数、延迟时序|metrics/series.csv.gz、mixed.csv.gz、seconds.csv、isolated.csv|532 条有明确方向的序列合计 112,942 个样本。整机日志补出的 239 个孤立样本单列。缺少匹配的统计行时保留缺测。|
|旧版大帧之后的等待|metrics/adjacent.csv、association.csv|A01 的 1,990 对相邻帧。后帧在途等待超过 40 毫秒的 66 对中，有 61 对的前帧至少 100,000 字节。|
|三版切窗对照|metrics/motion-full.csv|每种网络 384 组。试包每秒均达到 25 张新画面的组合为局域网 335 组、跨网 61 组。详见[交接结论](../../../docs/roadmap/evidence/2026-12-19/office/delivery/final/README.md)。|

A01、A05、A13 分别是 3、2、1 号真机包。A02 和 A03 是两个 ZIP。A09 与 A11 的文件名相同，内容不同，两份均保留。A14 的录制和文本在这批数据里都有副本，原包仍单独保存。公开的 sources.csv 只使用匿名短号，数字来自去重序列。新试包的六类 office 诊断事件在这些历史日志里没有匹配记录，缺测不能填成零等待。

## 复算

```sh
python3 -B verify.py --replay
python3 -B verify.py --motion
```

- `events.csv.xz` 仅含单端相对时钟、帧及传输数值、枚举、匿名序号。格式见 [recordings.rs](../../../scripts/office-replay/recordings.rs)。第一条命令恢复事件，重算 sessions、paths、seconds、isolated、display 五张表并逐一比对 SHA-256。
- `motion.tar.xz` 收录 4 组 × 2 种网络 × 3 个构建 × 6 段动画的 144 条合成时间线，保留复算所需的编码、调度、收发与显示字段。第二条命令重新分析 16 种显示相位，比对 30 行切窗统计。两条命令都只写临时目录。
- 上述数据覆盖本批实机输入及最近的切窗对照。未收录开发工作区的编译缓存和全部中间实验。各时间字段和模型边界见[回放说明](../../../scripts/office-replay/README.md)。

## 私下还原原包

`raw/inputs.tar.gpg.000` 到 `.007` 是同一个 GnuPG AES-256 加密压缩包的连续分片。口令单独保管。安装 GnuPG 和 Python 3.12，选择仓库外的新目录，在终端执行下列命令并在 GnuPG 提示时输入口令。也可加 `--passphrase-file` 指定本机只读的口令文件。

```sh
python3 -B restore.py /path/to/private/office-1219
```

脚本先验分片摘要，完整解密验证后再解包，逐个比对原件 SHA-256。输出包括 `inputs/A01` 至 `inputs/A17` 下保持原文件名和字节的附件、`inputs.sha256`、私有索引和基准。原文、路径映射、绝对时刻和口令均不得提交到公开分支。完整复跑时回到仓库根目录，输出到全新私有目录。

```sh
bash scripts/office-replay/run.sh /path/to/private/office-1219/inputs \
  /path/to/private/new-run /path/to/private/office-1219/index/summary.json
```
