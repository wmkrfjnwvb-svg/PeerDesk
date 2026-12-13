# 外部网络实测数据交接

2026-12-13 · 7 个公开来源，9 张压缩表，共 603,852 行观测。各表粒度不同，同一会话可能跨表。条数不等于仿真场次。

**先分清用途。** [微软 start400](../mmsys24/README.md#可选启动集-start400) 可直接生成带容量和丢包真值的启动输入。本目录保留现场测到的吞吐、时延和丢包，供校准或检查假设。吞吐受应用供给、测量协议与拥塞控制影响，不能写成瓶颈容量。当前未接入产品、仿真器或默认门槛。

## 从干净目录读取

仓库根目录执行，只需要 Python 3.10+ 标准库，无需下载原包，无需构建客户端。

```sh
python3 -I scripts/pack_network_samples.py
python3 -I scripts/test_network_samples.py
python3 -I - <<'PY'
import csv, gzip
from pathlib import Path
root = Path('crates/e2e/traces/measurements')
for row in csv.DictReader((root / 'catalog.csv').open()):
    with gzip.open(root / 'data' / (row['series'] + '.csv.gz'), 'rt') as f:
        print(row['series'], row['rows'], next(csv.reader(f)))
PY
```

[清单](catalog.csv)列出每张表的 DOI、许可、行数、分组键、时间列、采样间隔和解压后 SHA-256。先按 `group_by` 分组，再按时间读取。`single` 表示单条记录序列。空字段表示未提供或缺测。保留数值零、失败标记、时间间隙和同一时刻的不同记录。不要跨会话补值、把缺测当零或将各方向拼成同步链路。

## 数据字典

|表名|行数|来源和处理|使用边界|
|---|---:|---|---|
|target-x|60,000|德国 WZL 私有 5G NSA。10 组上行和 10 组下行，每组 300 秒。保留 iPerf3 区间起止秒，转为 Mbps，排除整段汇总|每 100 ms 的应用吞吐。上行存在零值，须另查测量条件，不能按断网解释|
|smart-ez|34,798|5 个实验、580 次测试。保留秒序号、方向、协议、并发数、吞吐和可用的丢包百分比。配置与测试编号在每个实验内重编|579 条序列各 60 行，1 条只有 58 行。MPTCP 聚合吞吐不能当作单条 Wi-Fi 或 5G 链路容量|
|rome|82,561|罗马移动测量的 20 个主动测试文件。使用相对毫秒、原标签 4G 或 4G5G、当前窗口 RTT 中位数与报失包数。去掉坐标、原始小区号和无观测的行|LTE 和 NR 分别与上一个有效 PCI 比较，1 为变化，0 为相同，空为缺测或首个值。间隔内的切换时刻未知，PCI 变化不能直接认定跨网切换。报失包数不是丢包率。未收录定位信息密集的 passive.csv|
|victoria-rtt|141,885|加拿大维多利亚 Starlink，2023-09-13 起始时间 00:40 至 02:30 UTC 的 12 次双向探测，每次约两分钟。保留发包 Unix 纳秒、序号、原始丢失标签和 RTT 纳秒|名义 10 ms。保留 false、true_up、true_down 与缺失 RTT，不按固定步长重造时间|
|victoria-dl|14,400|上述 12 次并行的 iPerf3 下行测试，记录相对秒和 bps，每个 run 有 1,200 个区间|按 run 配对。两种工具启动时间可能有偏差，不能按行号直接对齐|
|athens-rtt|17,714|雅典固定终端，2026-05-11 至 05-18。两个目标重编为 1、2，按 UTC 和目标合并 RTT 最小、平均、最大值、丢包百分比和抖动|约每分钟一次，每个目标 8,857 行。保留间隙，排除同包 4 月数据|
|athens-throughput|1,772|同一周的 iPerf3 及 Speedtest 上下行 Mbps，按 UTC 合并。分别保留 iPerf3 上下行错误标记|约五分钟一次。适合观察日内波动，不提供毫秒级数据|
|texas|1,000|美国德州沿海 Starlink。取相对秒、时延、抖动、丢包率与上下行 Mbps，剔除定位和绝对时间|每分钟一次。原文件时间在 11 月，发布描述称夏季，未据此推断季节或天气效应。许可核对见下|
|by-sa/brisbane|249,722|LENS 澳大利亚布里斯班单次一小时 IPv6 ping。提取相对到达微秒、回包序号和 RTT 毫秒。只保留收到的回包|名义 10 ms，实际间隔不固定，序号有回绕。不可用缺号直接推断丢包。单独按 CC BY-SA 4.0 分发|

smart-ez 的实验键为原包名前八位。927c8d51 是 Wi-Fi 6 和 5G 单路径，73b9e519 是默认 MPTCP 调度，3b6df858 是轮询，90bf1e14 是 80 MHz Wi-Fi 下的轮询，46006468 是不同缓冲配置的实验。按 `experiment,flow` 区分试次。`config` 仅为组号，具体缓冲参数查原包。rome 的 run 按 [sources.csv](sources.csv) 中 6759808 的行序从 1 编号。

## 从原文件复建

[输入索引](sources.csv)包括 30 个文件的固定下载地址、保存名、字节数、SHA-256 和 HTTP Range。只有审计原始文件或重建才需要下载。原包可能包含地址、标识和地理位置，保存在仓库之外。不要执行压缩包里的程序。

1. 逐行取 URL，将响应按 local_name 保存到同一目录。range 列非空时向原站发送对应 Range 请求，要求 206 并核对范围，拒绝整包回退。10020034 只取前 32 MiB，15331299 只取前 4 MiB。两份摘要针对前缀，只使用其中的完整成员。其余文件按整个输入核验。
2. 准备 Python 的 zstandard 模块。执行 `python3 -I scripts/pack_network_samples.py --rebuild /path/to/raw /path/to/new-pack`。只读原文件，输出必须为新目录。脚本校验来源摘要后转换，再按清单核对每张表。遇到失败，保留原数据及失败记录，不要覆盖清单来消除差异。
3. 后续若按实测分布建模，先标为合成输入，保存模型、分组、种子和校准误差，与微软配对真值和用户故障复现分别报告。

## 署名与许可

以下数据均按来源授权，表中说明了选取、单位转换和删减。保留本页、清单、原始链接和变更说明。除单列的 LENS 外，派生数据依 [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/) 提供，代码沿用项目许可。来源作者没有为 PeerDesk 背书。

- Lucas Manassés Pinheiro de Souza、Ana Laura Soethe Chagas。[Network Throughput Evaluation for Edge-Controlled Robotics](https://doi.org/10.5281/zenodo.17453716)。
- Miguel Catalan-Cid、Ferran Cañellas。[6GSMART-EZ MPTCP Dataset](https://doi.org/10.5281/zenodo.17737767)。
- Konstantinos Kousias、Mohammad Rajiullah、Giuseppe Caso、Ozgu Alay、Anna Brunstrom、Luca De Nardis、Marco Neri、Usman Ali、Maria Gabriella Di Benedetto。[Implications of Handover Events in commercial 5G Non-Standalone Deployments in Rome](https://doi.org/10.5281/zenodo.6759808)。
- Jinwei Zhao、Jianping Pan。[Starlink Latency and Downlink Throughput Measurement Dataset](https://doi.org/10.5281/zenodo.10020034)。
- George Lyberopoulos、Eleni Theodoropoulou、George Pappas。[7-Day Starlink Performance Characterization in Athens, Greece](https://doi.org/10.5281/zenodo.20796667)。
- Md Muntasir Hossain、Xingya Liu、Helen H Lou、Ruhai Wang。[Southeast Texas Coastal Areas v2](https://doi.org/10.6084/m9.figshare.30929588.v2)。Figshare API 的许可字段为空，采用[该版本 DataCite 注册记录](https://api.datacite.org/dois/10.6084/m9.figshare.30929588.v2)明确列出的 CC BY 4.0。原数据描述与时间存在差异，限作校准参考。
- Jinwei Zhao、Jianping Pan。[LENS: A LEO Satellite Network Measurement Dataset – 202503](https://doi.org/10.5281/zenodo.15331299)，[项目](https://github.com/clarkzjw/LENS)。仅 `data/by-sa/brisbane.csv.gz` 及其改编采用 [CC BY-SA 4.0](https://creativecommons.org/licenses/by-sa/4.0/)，另见该目录许可说明。
