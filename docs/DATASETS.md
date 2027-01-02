# PeerDesk 用到的外部数据集

2027-01-02 整理。逐项事实（许可原文、下载地址、取了什么、校验和）以机器可读的登记表
[`crates/e2e/traces/SOURCES.csv`](../crates/e2e/traces/SOURCES.csv) 为准；本页是给人看的说明，两者不一致时以登记表为准并改本页。
检查命令：`python3 -I scripts/test_sources.py`。

## 1. 规矩

**没有完整、核实过的登记行，任何外部数据都不进仓库。** 每份数据必须能追溯：官网、下载地址、许可原文和出处、署名、做过的修改。

- 许可要允许商用。CC BY、CC0 可以，署名并写明修改。
- CC BY-SA（相同方式共享）只能放在 `by-sa/` 目录单独分发，不用于训练。
- 非商用许可不用。GPL 授权的数据不收。
- **没有许可声明的先问作者，拿到书面同意再收。**
- 靠书面确认的，登记回复人、日期和内容要点，不记私人邮箱。

## 2. 总览

| 数据 | 网络，何时何地测 | 内容 | 仓库里 / 上游 | 许可 | 状态 |
|---|---|---|---|---|---|
| 微软自带 24 通 | 仿真器生成的通话（MMSys 2024） | 容量、丢包 | 24 / 24 | CC BY 4.0（另有 MIT） | 在用 |
| 微软仿真集 | 同上 | 容量、丢包 | 开发 6,716 + 留出 1,982 / 9,405 | CC BY 4.0（作者邮件确认） | 在用 |
| 微软测试床集 | 测试床上的 Teams 通话 | 没有容量真值 | 0 / 18,859 | CC BY 4.0（作者邮件确认） | 暂缓 |
| UCC 4G | 爱尔兰两家运营商，2017–2018，静止、步行、开车、公交、火车 | 下行、上行吞吐，每秒 | 135 / 135 | CC BY 4.0 | 26 条接入，109 条未接线 |
| Lumos5G | 美国明尼阿波利斯毫米波 5G，步行、开车 | 下行吞吐，每秒 | 118 / 118 次 | CC BY 4.0 | 8 条接入，110 条未接线 |
| 5Gophers | 美国首批商用 5G，2019 | 下行吞吐、往返延迟 | 335 条轨迹 | CC BY 4.0 | 17 条接入，318 条未接线 |
| Sunway 吞吐（马来西亚） | 三家运营商 4G/5G NSA，2026-01～02，步行廊道、接驳车、BRT | 上行吞吐，每秒 | 13 条上行（3,696 秒） | CC BY 4.0 | 已转换，未接线、未划分 |
| Sunway QoE（马来西亚） | 三家运营商，2024-12～2025-04，步行、接驳车、BRT | 信号、瞬时码率 | 只存原样压缩包 | CC BY 4.0 | 只作校准参考 |
| Starlink LEONET'25 | 瑞典卡尔斯塔德，2025-04 | 上下行单向延迟 | 3 / 1,437 次 | CC BY 4.0 | 在用，扩充暂缓 |
| TARGET-X | 德国私有 5G NSA | 上下行吞吐，100 ms | 10 + 10 组 | CC BY 4.0 | 已收录，无转换器 |
| 6GSMART-EZ | 5G 与 Wi-Fi 6 实验 | 吞吐、丢包，每秒 | 580 次测试 | CC BY 4.0 | 已收录，无转换器 |
| 罗马切换 | 意大利罗马 4G/5G NSA 移动测量 | RTT、丢包数、小区变化 | 20 个文件 | CC BY 4.0 | 已收录，无转换器 |
| 维多利亚 Starlink | 加拿大，2023-09 | RTT、下行吞吐 | 12 次 | CC BY 4.0 | 已收录，无转换器 |
| 雅典 Starlink | 希腊固定终端，2026-05 | RTT、丢包、抖动、吞吐 | 7 天 | CC BY 4.0 | 已收录，无转换器 |
| 德州 Starlink | 美国德州沿海 | 延迟、丢包、吞吐，每分钟 | 1,000 行 | CC BY 4.0（只见于 DataCite） | 已收录，无转换器 |
| LENS 布里斯班 | 澳大利亚 Starlink，2025-03 | RTT | 1 小时 | **CC BY-SA 4.0** | 单独存放 |

## 3. 逐个数据集

下面说的“怎么进仿真”来自 [`crates/e2e/src/traces.rs`](../crates/e2e/src/traces.rs) 开头的注释。A 端是被控端，B 端是控制端。
哪一套测试用哪些数据、多久跑一次，见[仿真数据盘点](research/sim-data-inventory.md)。

### 3.1 微软 MMSys 2024 带宽估计挑战赛（三份）

- **官网**：<https://github.com/microsoft/RL4BandwidthEstimationChallenge>；论文 Khairy 等，arXiv:2403.06324。
- **下载**：
  - 自带 24 通：仓库的 `data/` 目录。
  - 仿真集：`https://dnschallengepublic.blob.core.windows.net/bwechallenge-2023/emulated_dataset/`（3 块）。
  - 测试床集：同一地址下的 `testbed_dataset/`（5 块）。
- **许可和证据**：
  - 仓库 README“Legal Notices”原文：“Microsoft and any contributors grant you a license to the Microsoft documentation and other content in this repository under the Creative Commons Attribution 4.0 International Public License … and grant you a license to any code in the repository under the MIT License.”
  - 上游自相矛盾：README 说 CC BY 4.0 见 `LICENSE`，而 `LICENSE` 文件实际是 MIT，`LICENSE-CODE` 返回 404。两种许可的要求我们都照办。
  - 两个 Azure 大数据集：README“Dataset licenses”一节只有免责声明。依据是**书面确认**：挑战赛作者 Sami Khairy 2026-12-01 回信确认按 CC BY 4.0 授权。邮件原件不在仓库里，本次无法复核原件。
- **署名**：数据：Microsoft，ACM MMSys 2024 Bandwidth Estimation Challenge（Khairy et al., arXiv:2403.06324），CC BY 4.0，已修改。
- **取了什么、改了什么**：只取容量和丢包率；按 60 ms 步长截窗或整通转换；取整到 bps 和千分比；只记变化时刻。详见 [mmsys24 说明](../crates/e2e/traces/mmsys24/README.md)。
- **怎么进仿真**：容量和丢包放在 B 端出口下行（画面方向）；其余路径段按“Wi-Fi + 有线宽带、同国”合成。130 场套件另设 RTT 和编码耗时。
- **局限**：是仿真器生成的通话，**不是真实用户通话**；没有 RTT、抖动和地域信息；相同网络形状会对应多通，不能当独立链路数。
- **位置和重新生成**：`crates/e2e/traces/ms-*.csv`、`ms-full/`、`mmsys24/`；`scripts/ms-traces.py`、`ms-traces-full.py`、`fetch-ms-azure.py`、`mmsys_catalog.py`。

### 3.2 UCC 4G LTE

- **官网**：<https://www.ucc.ie/en/misl/research/datasets/ivid_4g_lte_dataset/>
- **下载**：<https://zenodo.org/records/1219679> 的 `LTE_Dataset.zip`（md5 `27da16b90a94ded3511bad9682f2e166`）。
- **许可**：Creative Commons Attribution 4.0，见 Zenodo 记录元数据和 DataCite。
- **署名**：Raca、Quinlan、Zahran、Sreenan，“Beyond Throughput: a 4G LTE Dataset with Channel and Context Metrics”，ACM MMSys 2018，CC BY 4.0，已修改。
- **取了什么、改了什么**：135 条全部。只留每秒下行、上行吞吐；去掉位置、小区、运营商、速度和信号列；软件没在下载的秒沿用上一秒。原 26 条各 600 秒，其余整段。
- **怎么进仿真**：下行吞吐当 B 端出口下行容量，每个种子从不同的一秒开始循环。原上行列只是确认流量，**不用**；上行是蜂窝类型的合成轨迹。其余段合成。
- **局限**：吞吐只是容量的**下界**；爱尔兰 4G，不代表中国网络。
- **位置和重新生成**：`crates/e2e/traces/ucc-4g/`；`python3 -I scripts/ucc4g-traces.py <Dataset 目录> <输出> --all`。

### 3.3 Lumos5G 1.0

- **官网**：<https://networking.umn.edu/lumos5g>
- **下载**：官网页面链接的 <https://drive.google.com/file/d/1spFuxOe5VFyWOHdeJsBeHPHbHiGidw22/view>
- **许可**：压缩包里的 `LICENSE`（仓库副本 [LICENSE](research/data/lumos5g/LICENSE)）：“Lumos5G 1.0 dataset is licensed under the Creative Commons Attribution 4.0 International License.”
- **署名**：Narayanan 等，Lumos5G，ACM IMC 2020（doi:10.1145/3419394.3423629），CC BY 4.0，已修改。
- **取了什么、改了什么**：118 次测量全部；去掉位置列；只留每秒下行吞吐和是否在 5G。原 4 条步行只取前 600 秒。
- **怎么进仿真**：下行吞吐当 B 端出口下行容量（下界）；B 端出口两个方向的延迟换成 5Gophers 的毫米波 ping（往返一半当单程，**假设**上下行对称）；上行是蜂窝类型的合成轨迹。
- **局限**：美国一地、第一代毫米波、只有下行，不代表今天的网络和中国的 5G。
- **位置和重新生成**：`crates/e2e/traces/lumos5g/`、`docs/research/data/lumos5g/`；`scripts/lumos5g-traces.py <csv.xz> <输出> --all`。

### 3.4 5Gophers 1.0

- **官网**：<https://networking.umn.edu/5gophers>
- **下载**：官网页面链接的 <https://drive.google.com/file/d/1lmyDBMJEK9aCGcbd9CxHyDu4hxvyLyif/view>
- **许可**：压缩包里的 `LICENSE`（仓库副本 [LICENSE](research/data/5gophers/LICENSE)）：“5Gophers 1.0 dataset is licensed under the Creative Commons Attribution 4.0 International License.”
- **署名**：Narayanan 等，“A First Look at Commercial 5G Performance on Smartphones”，WWW 2020（doi:10.1145/3366423.3380169），CC BY 4.0，已修改。
- **取了什么、改了什么**：开车 6 条、步行 1 条、5G 第一跳 ping 10 条（原默认），另加静止吞吐 120、ping 24、视距 94、遮挡 2、朝向 18、距离 60。没转：没有顺序的 RTT 汇总和网页下载耗时。
- **怎么进仿真**：和 Lumos5G 一样；ping 按种子轮流配给所有 5G 轨迹，拟合成固定基础延迟加抖动。
- **局限**：2019 年美国；新增的大多是 40–60 秒的静止毫米波测量，速率可达约 2 Gbps，汇总时要单独成层，别让它们主导总数；单条 TCP 的测量受 TCP 限制。
- **位置和重新生成**：`crates/e2e/traces/5gophers/`、`docs/research/data/5gophers/`；`scripts/5gophers-traces.py <解开的目录> <输出> --all`。

### 3.5 Starlink 单向延迟（LEONET 2025）

- **官网和下载**：<https://zenodo.org/records/16275284> 的 `StarlinkOWD.zip`（5.89 GB，md5 `a1557480d537b5c8724bba1cb80721ae`）。
- **许可**：Creative Commons Attribution 4.0 International，见记录元数据和 DataCite。
- **署名**：Garcia、Sundberg、Brunstrom，“A Detailed Characterization of Starlink One-way Delay”，ACM LEONET 2025，CC BY 4.0，已修改。
- **取了什么、改了什么**：3 次测量，按 60 ms 取单向延迟中位。同一数据还用来校准合成 Starlink 类型。
- **怎么进仿真**：放在 A 端出口段（被控端在用 Starlink 的家里），上下行各用各的轨迹；速率、丢包和其余段按类型合成；超过 50 秒停在最后一个值。
- **局限**：只有延迟；一个地点；缺号不能当丢包。
- **位置和重新生成**：`crates/e2e/traces/starlink/`；`scripts/starlink-traces.py convert <zip> <输出> <测量名>…`。

### 3.6 实测摘录（`crates/e2e/traces/measurements/`）

七个来源，603,852 行。**目前只做校准和核对参考，没有转换器，不直接进仿真**（早期 H.264 摸排按其中几项的分位数合成过压力场景）。
逐表字段和限制见[该目录的说明](../crates/e2e/traces/measurements/README.md)；固定下载地址和 SHA-256 见 `sources.csv`；
重建用 `scripts/pack_network_samples.py`。许可都在 2027-01-02 用 DataCite 记录核对过。

| 数据 | 官网 | 许可原文 | 署名（均注明已修改） | 局限 |
|---|---|---|---|---|
| TARGET-X | <https://zenodo.org/records/17453716> | Creative Commons Attribution 4.0 International | de Souza、Chagas | 应用层吞吐；下行顶在约 940 Mbps |
| 6GSMART-EZ | <https://zenodo.org/records/17737767> | 同上 | Catalan-Cid、Cañellas | 多路径聚合吞吐不是单链路容量 |
| 罗马切换 | <https://zenodo.org/records/6759808> | 同上 | Kousias 等 | 报失包数不是丢包率 |
| 维多利亚 Starlink | <https://zenodo.org/records/10020034> | 同上 | Zhao、Pan | 只取了开头一段 |
| 雅典 Starlink | <https://zenodo.org/records/20796667> | 同上 | Lyberopoulos 等 | 约每分钟一次 |
| 德州 Starlink | <https://figshare.com/articles/dataset/30929588/2> | 同上（只见于 DataCite 注册记录；Figshare API 的许可字段是空的，建议向作者确认） | Hossain 等 | 每分钟一次，只作参考 |
| LENS 布里斯班 | <https://zenodo.org/records/15331299> | Creative Commons Attribution Share Alike 4.0 International | Zhao、Pan | 只有收到的回包；单独放 `by-sa/` |

### 3.7 引用的公开数字和标准

合成网络类型的参数引用了 FCC、M-Lab 等公开统计数字（出处记在类型调研 `industry-network-types.md` 里，该文件已不在当前分支），
测试用例参数来自 RFC 8867、RFC 8868。仓库里没有这些来源的数据文件或原文，只有参数值。
**这些出处的使用条款没有逐个核对（unverified）**；要引入它们的数据文件，先按第 6 节登记。

### 3.8 Sunway 多运营商吞吐数据（马来西亚）

- **官网和下载**：<https://data.mendeley.com/datasets/8vvn3k3hmz/1>（doi:10.17632/8vvn3k3hmz.1，2026-07-15 发布，项目负责人 2027-01-02 下载）。
- **许可和证据**：CC BY 4.0。页面和官方公开接口的 `data_licence` 字段都这么写；压缩包里只有一个 CSV，**没有许可文件**。包内 CSV 的 SHA-256 与官方接口一致。
- **署名**：Kabeer、Nuriftitah、Nordin（2026），Mendeley Data V1，CC BY 4.0，已修改。
- **内容**：Samsung S24 + Keysight Nemo Handy，Sunway City；48,618 行，约 0.5 秒一行，7 天，三家匿名运营商。NR 行是 NSA 的辅小区（SCG PSCell）。
- **取了什么**：只转上传段里不少于 30 秒的 13 段，在 `crates/e2e/traces/sunway/`，清单和分组（测量日 + 运营商，共 5 组）在 [`NEW-2027-01-02-sunway.csv`](../crates/e2e/traces/NEW-2027-01-02-sunway.csv)。转换：`scripts/sunway-traces.py`。
- **没转的**：下载段多数时间停在约 2.5 Mbit/s（整体中位 2.46，公交段 90 分位 2.57），像是服务器或应用限速；个别段到过约 20 Mbit/s。当容量用会模拟出不存在的慢链路。YouTube 段是应用按需取数。原样压缩包留着，以后需要可以再转。
- **局限**：
  - 上行只能**假定**是打满链路的传输（数据说明没写上传方式）；三家 90 分位都在 31～34 Mbit/s、99 分位 36～38 Mbit/s，很接近，不能排除有套餐或服务器上限。
  - 很不均衡：13 条里运营商 B 占 10 条，步行廊道只有 B 在 2026-02-10 一天的 6 条。按组留出时要注意。
  - 只有吞吐，没有延迟和丢包。NR、LTE 行交替记录同一个总吞吐（两类行分布相同），按时间平均，不相加。
- **原样压缩包**含经纬度、PCI、波束号（作者公开发布的内容，没有设备或个人标识），CC BY 允许再分发；轨迹里不带。

### 3.9 Sunway 城区 QoE 数据（马来西亚）

- **官网和下载**：<https://data.mendeley.com/datasets/dx5xyyfz2y/2>（doi:10.17632/dx5xyyfz2y.2，V2 2026-05-26 发布）。
- **许可和证据**：同上，CC BY 4.0，压缩包里没有许可文件；6 个文件的 SHA-256 与官方接口一致。附带的 `preprocessing.py` 没有运行。
- **署名**：Kabeer、Nordin、Behjati（2026），Mendeley Data V2，CC BY 4.0。
- **结论：只作校准参考，不转轨迹。** 30,925 行里 `DL_bitrate`、`UL_bitrate` 中位都是 0；`DOWNLOAD`、`UPLOAD` 测试段各 123 段，**最长 11 秒**。
- **和说明不一致的地方**：
  - 说明写有 HTTP、FTP、1080p 视频场景，数据里的 `Test_Status` 只有 DOWNLOAD、UPLOAD、PING、NONE。
  - 标为 5G 的 21,032 行，频点（`ARFCN`）全是 9310、带宽 20 MHz，看着是 LTE 锚点的参数，不是 NR 载波。
  - `SessionID` 不是一次连续的测量，很多编号跨多天。按运营商、间隔超过 60 秒切开，各约 26 段，中位约 15 分钟，最长约 50 分钟。
  - 延迟只有 66 行有值，丢包恒为 0。
  - 自带脚本会用各运营商的中位数、众数补缺失值，哪些值是补的分不出来。

## 4. 开发集和验证集

划分清单在分支 `data/real-traces` 的 `crates/e2e/traces/SPLIT.md` 和 `SPLIT.csv`（合并后在同一路径）。
规矩：先分后看，整条轨迹划分，提交后不改；验证集平时不跑、不看逐场结果，只在一批改动定稿后跑一次看总数。
2027-01-02 新增的 537 条列在 [`NEW-2027-01-02.csv`](../crates/e2e/traces/NEW-2027-01-02.csv)，另有 13 条 Sunway 上行轨迹列在 [`NEW-2027-01-02-sunway.csv`](../crates/e2e/traces/NEW-2027-01-02-sunway.csv)。**都还没有划分，划分前不要跑。**

## 5. 看过但没用的

| 数据 | 结论和原因 | 联系方式或页面 |
|---|---|---|
| UCC 4G 辅助轨迹（55 条） | 不用：页面只有引用要求，没有许可文字 | [UCC 页面](https://www.ucc.ie/en/misl/research/datasets/ivid_4g_lte_dataset/)，论文作者 |
| UCC 5G | 不用：仓库是 GPL-3.0，Zenodo 标 “Other (Open)” | <https://github.com/uccmisl/5Gdataset> |
| 孟加拉达卡 LTE 切换 | 没收：只有信号和切换，没有吞吐、延迟、丢包（CC BY 4.0） | <https://data.mendeley.com/datasets/n2pvmtyn2j/1> |
| 台湾 NCC 行动网路量测 | 没收：只有乡镇、路线平均值（CC0） | <https://data.gov.tw/dataset/161791> |
| 奥地利 RTR-NetTest | **候选，还没取数据**。CC BY 4.0，另有第三方条款：GeoLite2 字段是 CC BY-SA，要丢掉 country/region；逐次曲线每方向约 7 秒（opentests 接口）；批量抓取前先联系 RTR | <https://w02.netztest.at/en/Opendata>、[字段说明](https://w01.netztest.at/en/OpenDataSpecification.html) |
| Mahimahi 蜂窝轨迹 | 不用：Debian 版权文件标 GPL-3+ | <https://github.com/ravinet/mahimahi> |
| Lumos 视频播放吞吐（GreenLv，和 Lumos5G 不是同一个项目） | 不用（产品负责人 2027-01-02 定）：页面看着像 MIT，许可文件 2026-12-21 起是 “MIT + NO CLAUDE License (MITNC-1.0)”，排除 Anthropic 及其产品，条件随衍生数据向下传递，和 Apache-2.0 不相容。数据是按视频分片记的速率，服务器限在 5 或 50 Mbps，不是链路能力。只读过许可和说明，没有取数据 | <https://github.com/GreenLv/Lumos> |
| Starlink INFOCOM 2023 | 暂缓（项目负责人 2027-01-02）。记录许可字段是 `mit-license`，但 LICENSE 原文说的是“软件和文档”，另一条记录标 other-open。恢复时单独放目录，并向作者确认 | <https://zenodo.org/records/7528175>，Sami Ma 等 |
| Starlink LEONET'25 扩充 | 暂缓（同上），许可没有问题 | 见 3.5 |
| WetLinks、Starlink-on-the-Road、MONROE-SOMETIME | 暂缓：CC BY-SA | 各自的 GitHub 或 Zenodo 页面 |
| NYU-METS | 暂缓：Open Database License（相同方式共享） | <https://github.com/NYU-METS/Main> |
| 北京大学高铁 LTE/5G | **值得问**：没有许可声明 | [页面](https://soar.group/projects/hsrnet/dataset.html)；论文邮箱 chenren.xu@gmail.com、pyyjason@pku.edu.cn、lrh2000@pku.edu.cn |
| Ghent 4G | 值得问：没有许可声明 | [页面](https://users.ugent.be/~jvdrhoof/dataset-4g/)；jeroen.vanderhooft@ugent.be |
| 挪威 HSDPA | 值得问：没有许可声明 | <https://datasets.simula.no/hsdpa/> |
| Puffer | 值得问：数据说明页没有许可声明 | <https://puffer.stanford.edu/data-description/> |

另有一些标着 CC BY 或 CC0、**内容还没检查过**的候选（例如中国高铁上行的 RailUP、上海 5G 延迟的 CICV5G）。
它们还没有登记行，按第 6 节走完才能收。

## 6. 加一份新数据

1. 找到官方页面和原始下载地址。
2. 读许可原文（仓库 LICENSE、压缩包内文件或记录元数据），确认它覆盖**数据**，不只是代码。没有就写信问作者。
3. 在 `SOURCES.csv` 加一行，所有字段填全；核实不了的写 `unverified`，这样的数据不能进仓库。
4. 下载到仓库外（`~/.cache/peerdesk/`），记校验和；压缩包里的东西不执行。
5. 写转换脚本，文件头写来源、许可、修改；只提交派生数据，超过几 MB 要压缩。
6. 在 `THIRD_PARTY_NOTICES.md` 加署名，在本页加一节。
7. 划分开发集和验证集，**在任何回放之前**。
8. 跑 `python3 -I scripts/test_sources.py`。
