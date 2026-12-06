# RDP UDP 传输（MS-RDPEUDP / MS-RDPEUDP2）的拥塞控制、丢包恢复、FEC，以及 URCP

读法说明：UDP2 规范（v20240423, rev 6.0）和 UDP v1 规范（v20251121）的 PDF 全文、URCP 技术报告 PDF 全文都下载后用 pdftotext 读过（原文）。
行号/章节号按 PDF 里的编号。专利不读。学术界 RDP 实测只搜了一次，没找到独立论文（见缺口）。

URLs：
- UDP2 目录页 https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpeudp2/9db34630-e880-4bfd-9d8d-50bc044c3288
- UDP2 PDF https://winprotocoldoc.z19.web.core.windows.net/MS-RDPEUDP2/%5bMS-RDPEUDP2%5d.pdf
- UDP v1 PDF https://winprotocoldoc.z19.web.core.windows.net/MS-RDPEUDP/%5bMS-RDPEUDP%5d.pdf
- URCP 页 https://www.microsoft.com/en-us/research/?p=165007 ；PDF https://www.microsoft.com/en-us/research/wp-content/uploads/2016/02/msrtech-report.pdf

## 1. MS-RDPEUDP2：速率控制与丢包恢复

### Takeaway
UDP2 规范本身没有写速率控制算法：只在摘要和 1.3 里说"URCP based rate control"、目标是"更高带宽份额、更小时延抖动、和其他流公平"，3.1 只规定传输骨架（窗口、ACK 格式、丢包判定的两条规则）。拥塞控制器是"实现自选"的一块，所有常数（探测、增减、启动）都没公开。能反推的信号只有：每包到达时间戳、ACK 发送时间间隔、丢包事件、overhead 字节数。

### Cited Findings
- 规范摘要："using a URCP based rate control"；1.3 列出两个目标：Utilize a higher network bandwidth share while reducing the variation in packet transit delays；Share network resources fairly with other competing flows。并称相对 RDP-UDP 和 RDP-TCP，尤其在有固有丢包噪声的广域网/无线网上改进 — [UDP2 PDF](https://winprotocoldoc.z19.web.core.windows.net/MS-RDPEUDP2/%5bMS-RDPEUDP2%5d.pdf) 摘要、1.3
- 规范只说 3.1.1.2.1：被移出发送窗口的包交给上层，"上层应包括 Reliability Controller（重传）、Congestion Controller（推断运行时网络状况）和消费载荷的组件"；没有给出 Congestion Controller 的任何公式 — 同上 3.1.1.2.1
- 窗口：发送/接收窗口都是环形缓冲，大小 1<<LogWindowSize（头部 A 字段 4 bit，2.2.1.1）；窗口字节数 = (1<<LogWindowSize)*MTU（2.2.1.1）。包状态：发送端 Pending/Received/Lost；接收端 Received/Pending — 同上 3.1.1.2.1/3.1.1.2.2
- 丢包判定（3.1.1.2.3）只有两条，阈值都"fixed or dynamically variable，视网络状况"，没给数：(a) 乱序：Pending 包的序号比已收到的最大序号小"一个设定量"就判丢；(b) 超时：发出后超过"一个设定时间"仍 Pending 就判丢，超时可动态调整以避免过多误判。一个包判丢时，窗口内更小序号的 Pending 包也一并判丢；并应发 AckOfAcks 让接收端移动窗口 — 同上 3.1.1.2.3
- 重传：每个包的数据体里先放递增的 ChannelSeqNum，发送端保留副本；判丢后用新的序号重发同一份数据，ChannelSeqNum 不变；接收端按 ChannelSeqNum 重排，有缺口就缓冲等待（保序可靠，对应 3.1.1.2.4）。注意是"丢了就重发新包"，没有 NACK：接收端只发 ACK / ACK Vector — 同上 3.1.1.2.4.1/2
- ACK 载荷（2.2.1.2.1）：SeqNum(2B，低 16 位)、receivedTS(3B，单位 4 微秒，低 24 位)、sendAckTimeGap(1B，毫秒：被确认包收到到 ACK 发出的间隔)、numDelayedAcks(4 bit)、delayAckTimeScale(4 bit)、delayAckTimeAdditions[]（每字节是相邻两个被合并确认的包的到达时间差，单位 (1<<scale) 微秒，倒序排列：第一项是最新包与次新包的间隔；scale 要选到所有项 ≤255）。含义：一个 ACK 可合并多个包，同时带回每包的接收时间，所以发送端可以重建每包的单向到达时间间隔（给时延梯度/包串带宽估计用）— 同上 2.2.1.2.1、3.1.5.6
- ACK Vector（2.2.1.2.6，3.1.5.7）：BaseSeqNum(2B)、codedAckVecSize(7 bit，最大 127)、TimeStampPresent(1 bit)、可选 TimeStamp(3B：最高未确认已收序号的接收时间)、可选 SendAckTimeGapInMs(1B，从最新数据包到达到本 ACKVEC 发出的间隔，255 表示无效不得使用；TimeStampPresent=1 时必须有)；codedAckVector 每字节两种编码：bit7=0 为位图模式（低 7 位对应后续 7 个序号，1=已收）；bit7=1 为游程模式（bit6 = 状态，低 6 位 = 游程长度）。例：基序号 1000，0x64 = 位图 1100100b → 1002、1005、1006 已收；0xE4 = 游程，已收 36 个（1000–1035）。接收端发现"有缺口"（已收最大序号之前还有未收到的包）时才发 ACKVEC，从第一个缺失序号开始描述；一个向量不够就发多个，只有最后一个带时间戳 — 同上
- AckOfAcks（2.2.1.2.4，3.1.5.3）：发送端告诉接收端"我现在等的最小序号"，接收端据此丢掉旧窗口，避免 ACKVEC 里重复报旧状态。发送端判丢后更新自己的下一个等待序号并发 AoA；收到更高序号的 ACK，或 ACKVEC 里最低缺失序号已超过 AoA 序号时停发；为省流量"SHOULD 只搭载在已有的外发流量上" — 同上
- DelayAckInfo（2.2.1.2.3，3.1.5.2）：由发送端发给接收端，字段 MaxDelayedAcks(1B)、DelayedAckTimeoutInMs(2B)。接收端收到包后累积 ACK，到超时或累积到 MaxDelayedAcks 个就必须立刻发 ACK。规范明确写：接收端延迟确认超过发送端给的参数，该包"MUST be considered lost and MUST be retransmitted"（即这是发送端丢包判定的依据）。MaxDelayedAcks 最大 15（3.1.5.2；注意 numDelayedAcks 字段是 4 bit，正好 ≤15）；发送端应让 delayedAckTimeoutInMs "远小于丢包超时"。连接初始化后的默认值：MaxDelayedAcks = 8、DelayedAckTimeoutInMs = RTT/2；发送端可随时多次发送新值 — 同上
- OverheadSize（2.2.1.2.2）：接收端告诉发送端 UDP 包大小减去用户数据大小的平均头部字节（1B），发送端用来把速率换算成线上字节 — 同上
- 保活：接收端在 ≤16 秒的间隔内发保活；发送端 16 秒收不到任何保活就判对端离线；没数据时也要定期 ACK，避免 NAT 映射过期（3.1.1.3）。定时器三个：Retransmit、Keepalive at sender、Delayed ACK（3.1.2）；3.1.6 "Timer Events: None"（细节全留给实现）— 同上
- 规范变更表里有一些实现注记，例如 "Windows" 上 ChannelSeqNum 的行为（脚注<1>），未读 — 同上附录

### Inferences
- UDP2 的 ACK 格式（每包接收时间戳 + ack 发送间隔 + 合并 ack 的包间隔数组）本质上就是 TWCC 的同类物：发送端能算出每包的单向时延变化和接收速率。所以"延迟感知"只能来自发送端的 URCP 式控制器，规范里没有额外信号。
- sendAckTimeGap 的作用是扣掉接收端延迟确认引入的人为 RTT 偏差（RTT = 收到 ACK 时刻 − 发包时刻 − 延迟确认时间），这是我们自己的反馈格式也需要的字段。
- 因为 MaxDelayedAcks 默认 8 且超时默认 RTT/2，UDP2 的反馈粒度是"每 8 包一次或半个 RTT 一次"，比 TWCC 的 50 ms 还粗或相近，取决于码率。这是推断，不是规范说的。

### Gaps
- UDP2 实际使用的拥塞控制常数（启动、增减步长、探测方式、丢包乱序阈值数值）没有公开：规范、MS 技术博客里都没找到。找到的只有 URCP 论文（下面第 3 节）。UDP2 是否原样用论文的 Table I，没有任何原文证实，标为未证实。
- 脚注 <1>–<3>（Windows 实现行为）没有逐条读。

## 2. MS-RDPEUDP v1：FEC、ACK、RTO、MTU、窗口

### Takeaway
v1 的 FEC 不是 XOR：是 GF(256) 上的线性组合，系数由 uFecIndex 决定，理论上能每块恢复 1 个包（规范明确"一个 FEC 包只能恢复所覆盖范围内的 1 个源包"）；RTO 下限 500 ms（v1）/300 ms（v2 协议版本），翻倍退避；拥塞控制只要求"NewReno 类"，靠 CN/CWR 位。这些都是 2008 年代的粗糙设计，延迟感知的部分完全在 UDP2/URCP。

### Cited Findings
- FEC 头 RDPUDP_FEC_PAYLOAD_HEADER（2.2.2.2，12 字节）：snCoded(4B，编码包序号)、snSourceStart(4B，覆盖的第一个源包序号)、uRange(1B，snSourceStart+uRange = 最后一个源包序号)、uFecIndex(1B，FEC 引擎生成)、uPadding(2B)。RDPUDP_PAYLOAD_PREFIX 里 cbPayloadSize(2B) 用来恢复被恢复包的真实长度（2.2.2.3）— [UDP v1 PDF](https://winprotocoldoc.z19.web.core.windows.net/MS-RDPEUDP/%5bMS-RDPEUDP%5d.pdf) 2.2.2.2/2.2.2.3
- 编码（3.1.1.6）：对 m 个源包按字节在 GF(2^8) 上做线性组合（"addition 等价于 XOR"，乘法是有限域乘），FEC 包长 = 块内最长源包，较短的源包零填充；系数 = Div(1, fecIndex XOR (源序号低 8 位))，即柯西矩阵式系数；fecIndex 随块更新，保证不落在块内序号上；解码用 Gauss-Jordan 求逆，"不是所有矩阵都可逆，解不出不致命"，R 模式靠重传、L 模式直接忽略；一个 FEC 包只能恢复范围内一个源包；FEC 包不确认、不重传；块大小 ≤255，或可以完全不发 FEC（1.3.2.2）；FEC 包不计入 ACK — 同上 3.1.1.6.2–3.1.1.6.4、1.3.2.2、3.1.1.4
- MTU（2.2.2.x SYN 数据）：uUpStreamMtu / uDownStreamMtu 必须在 [1132, 1232]；协商值 = min(己方通告, 对方 DownStream, 1232) + ACK_VECTOR_HEADER 最大长度 — 同上 3.1.5.1（行 825–837, 1100–1120）
- 接收窗口：RDPUDP_FEC_HEADER 里的 uReceiveWindowSize（2B），"必须设为接收缓冲大小"；发送端可发序号范围 (CumAcked+1)…(CumAcked+uReceiveWindowSize)；规范示例里值为 0x0400 = 1024 — 同上 2.2.2.1、3.1.1.x（行 672–679, 1567, 2164）
- ACK Vector / AckOfAcks 在 v1 里也存在（snAckOfAcksSeqNum，行 1854, 2390–2430）；细节未逐字段读，与 UDP2 相同思路但字段不同 — 同上
- 重传超时（3.1.6.1）：定时器 = max(最小 RTO, 2×RTT)，从首次发送算起；最小 RTO：协议版本 1 = 500 ms，版本 2 = 300 ms；同一包重传时"至少同样长"，实现注记：每次重传 RTO 翻倍，上限 120 秒；同一包重传 3–5 次仍无响应则关闭连接（Windows 实现重传 5 次）— 同上 3.1.6.1、脚注 <9><10>
- 延迟 ACK 超时（3.1.6.3）：协议版本 1 = 200 ms；版本 2 = 50 ms 或 RTT/2 取较大者 — 同上
- 拥塞控制（3.1.1.8）：发送端"MUST implement some form of Congestion Control"，"任何 NewReno 变种都可以"；收到 CN 必须立刻降速，下一个源包必须带 CWR；发送端只对每个 RTT 内的第一次丢包反应；RTO 超时重传时发送端 SHOULD 带 CWR（即使对端没发 CN）；接收端收到 CWR 才停发 CN；发送端记住带 CWR 的包序号，忽略 snSourceAck 小于它的后续 CN — 同上 3.1.1.8
- 丢包通知（3.1.1.4）：丢包通过 ACK 向量和 CN 告知，重传方式规范"不指定"，可用 Fast Retransmit（3.1.1.5）— 同上
- 保活：65 秒收不到对端任何数据报则关闭（v1，3.1.1.9）— 同上

### Inferences
- v1 的 FEC 是 GF(256) 柯西系数线性码，不是文档里常被说的"XOR"。但因为每块只发 1 个 FEC 包，编码能力等价于单奇偶校验（只恢复 1 个），GF 系数只在"多个 FEC 包覆盖相同源包"时才有用。没有证据表明 Windows 实际发多个 FEC 包。
- v1 的重传最小 500 ms 对远程桌面交互是灾难（一次尾部丢包停 0.5 s），这很可能是 UDP2 改成"乱序阈值 + 动态超时"的原因（推测，规范没说）。

### Gaps
- v1 里 ACK Vector 和 ACK 的逐字段格式、窗口大小的动态规则（Windows 实际的 receive window 值）没逐条读。
- 没有找到 Windows 实际使用的 NewReno 常数（初始窗口、ssthresh）。

## 3. URCP（Microsoft Research，MSR-TR-2013-64）

### Takeaway
URCP = "Universal Rate Control Protocol"。核心：把"延迟噪声"（与速率无关的固有时延抖动，Wi-Fi/蜂窝上很大）和"排队延迟"分开，用效用最大化（UM）速率更新式 ΔR = k2(k0 − δ·R)ΔT，并让 k0、k2 随估计出的 R_MAX（链路容量）和 δ_MIN（固有时延噪声）自动调整，使稳态工作点 ≈ (R_MAX, δ_MIN)，即满带宽、几乎无排队。局限很明显：它靠 R_MAX 的历史最大值和 δ_MIN 的历史最小值，对"策略器"这类容量不是常数的链路，论文自己说要加一个基于丢包的控制器取 min，而且论文没有做策略器实验。

### Cited Findings
- 论文信息：Di Xie、Sanjeev Mehrotra、Jin Li（Microsoft Research）、Y. Charlie Hu（Purdue），2013 年 6 月，MSR-TR-2013-64 — [MSR 页](https://www.microsoft.com/en-us/research/?p=165007)、[PDF](https://www.microsoft.com/en-us/research/wp-content/uploads/2016/02/msrtech-report.pdf)
- 定义：固有时延 δ_inherent = δ_propagation + δ_noise，排队延迟 δ_queuing；运行时延 δ_operating = δ_prop + δ_noise + δ_queuing（式 1）；丢包 ε_operating = 1 − (1−ε_noise)(1−ε_queuing) ≈ ε_noise + ε_queuing（式 2）。传统估计 δ_queuing ≈ δ_operating − δ_prop（式 3）在噪声网络上错 — PDF 第 I 节
- 引言明确把 traffic policers 列为中间盒之一，与 NAT、防火墙一起造成"噪声" — PDF 第 I 节第一段
- 基础 UM 速率式（式 6，第 IV-D 节）：ΔR = k2(k0 − ρR(t))ΔT；R(t+ΔT) = max(R(t)+ΔR, 0)；ρ 通常取式 4 的时延度量（δ = 观测单向时延 − 最小单向时延 = δ_queuing + δ_noise）；效用函数 U(R) = k0·log(R)。ΔR=0 时工作时延 δ = k0/R（式 11）。固定 k0 的版本：干净网络好，噪声网络不能打满链路 — PDF 第 IV-D、VI 节
- 自适应（Table I，三级时间尺度由慢到快）：每收到一个包，把当前速率 R(t) 放进滑动窗口算 R_AVE，把时延度量 δ 放进滑动窗口算 δ_AVE；
  - R_MAX ← max(R_MAX, R_AVE)（式 14）
  - δ_MIN ← min(δ_MIN, δ_AVE)（式 15）
  - k0 = ( sqrt(R_MAX/R_AVE)·δ_MIN + β(δ_AVE − δ_MIN) ) · R_AVE（式 16）
  - k2 = R_MAX / ( sqrt(k0·M) · sqrt(R/R_MAX)... ) — 式 17 在 PDF 文本里排版被打乱，原文意思：k2 = R_MAX / sqrt( k0·M·R_MAX/R ... 的形式)；逐字不可靠，见缺口。解释（第 VI-C 节）：M·sqrt(R/R_MAX)" 可看作"到达 R_MAX 需要的 RTT_min 个数"，R 远小于 R_MAX 时更快
  - ΔR = k2(k0 − δR(t))ΔT，R(t+ΔT) = max(R(t)+ΔR, 0)（式 18）
  — PDF 第 VI-A 节
- 初始化：δ_MIN 初值 = 先低速发送，对相应包的时延度量取平均；R_MAX 初值 = 慢启动（指数）爬升得到；k0 初值按式 13（k0 ≥ R_MAX·E[δ_noise]，充分条件）。"其他方法也可以" — 第 VI-A 节
- 参数：β = 0.8（"通过实验设定"，β∈(0,1)）；M = 100（收敛速度，"在几个网络上实验后设定"，例：M=100、R=R_MAX/10 时约 31.6 个 RTT 到达 R_MAX）。β、M 都与网络无关（"universal"）— 第 VI-B/C 节
- 稳态工作点（式 19）：δ_operating = max( δ_MIN_true, δ_MIN·( (sqrt(R_MAX/R_op) − β)/(1−β) ) )；R_operating = min( R_MAX_true, R_MAX / ( (δ_op/δ_MIN)(1−β)+β )^2 )。R_MAX、δ_MIN 准确时单流 δ_op ≈ δ_MIN，R ≈ R_MAX，与 β 无关 — 第 VI-B 节
- 估计错误的后果：R_MAX 高估（或多流）使工作时延按 sqrt(R_MAX/R_op) 增长（比线性好），β=0 时最好；δ_MIN 低估 2 倍则可达速率只有容量的 1/4（∝ (δ_MIN/δ̄_MIN)^2）；β=1 时 δ_MIN 低估无影响但时延可无界增长（"R_MAX 稍大于 R_op 就无限时延"）；R_MAX 低估、δ_MIN 高估都会被式 14/15 自动纠正 — 第 VI-B 节
- 公平性：所有流收敛到同一 k0 即公平；k0 由 R_MAX 和 δ_MIN 决定，两者是稳定参数，故公平；sqrt(R_MAX/R_AVE) 项让低速流有更大 k0，从而从高速流手里夺回份额。与 TCP 竞争：TCP 抬高 δ_AVE，URCP 的 βδ_AVE 项随之抬高 k0（"有效竞争"），β<1 提供把时延往 δ_MIN 拉回的压力。实测：两个 URCP 流（cable、WiMAX）、URCP+TCP 一行（Table IV）— 第 VI-B/D 节、VII 节 Fig. 9/10、Table IV（数值未逐条读）
- 多信号：每个拥塞信号一个 URCP 控制器，实际速率取 min（R = min(R_δ, R_ε)）。浅缓冲例子：缓冲 < δ_operating 时时延工作点达不到，R_δ 会无界增长，由丢包控制器 R_ε 约束，得到工作丢包率 ε_operating — 第 VI-E 节（这是论文唯一提到浅缓冲/限速场景的地方，未实验）
- 实验设置：真实网络 ADSL、cable、以太网（限速 rate limiting）、公共 Wi-Fi、WiMAX（Clearwire）、4G HSPA+（T-Mobile）；客户端发、服务器收，瓶颈在客户端接入；对比 TFRC、TCP NewReno（Windows 默认）、TCP Vegas（Linux 实现移植）、WebRTC（rate control 取自 [19]，即 draft/早期 GCC）、固定参数 UM（k0=16000 bit，k2=0.6）；视频 JM 编码、丢弃迟到包、按 PSNR 评价 — 第 VII 节
- Table II（平均速率 kbps / 平均时延 ms / 90% 时延 ms / 丢包率 / PSNR dB）：
  - ADSL：URCP 753.3/11/16/0.0022/47.3；TCP-NR 825.3/860/1295/0.0057/32.4；WebRTC 636.7/19/32/0.0003/46.5；Vegas 661.4/23/24
  - Cable：URCP 990.6/14/27/0.0005/48.3；TCP-NR 1001.8/386/489；WebRTC 292.5/2/3/丢包 0.1219/PSNR 28.6（WebRTC 只用了约 30% 的容量，丢包 12%）
  - 以太网（限速）：URCP 8136.0/0.77/1.10/0/52.4；TCP-NR 9218.1/6.90/6.98/0.0250；TFRC 3865.9/2.51/5.74/0.0542；WebRTC 7989.5/5.27/12.0/0
  - Wi-Fi：URCP 516.4/41/82/0.0249/44.7；TCP-NR 501.7/252/403/0.0164；WebRTC 461.0/16/42/0.0020/44.4（URCP 在 Wi-Fi 上时延和丢包都比 WebRTC 差，吞吐高 12%）
  - WiMAX：URCP 451.1/26/41/0.0002/45.1；TCP-NR 459.0/2050/2926；WebRTC 212.2/58/94
  - 4G HSPA+：URCP 1491.9/37/69/0.0039/50.2；TCP-NR 1472.7/281/401；WebRTC 639.7/39/53/0.0008/47.5（URCP 约 2.3 倍吞吐）
  — 第 VII 节 Table II
- 摘要结论：吞吐与 loss-based 方案相当，运行时延最多比 TCP NewReno 低 100 倍（Clearwire WiMAX）；与 delay-based 方案（WebRTC）时延相近，噪声网络上吞吐高到约 2.5 倍（T-Mobile HSPA+）— 摘要
- Table III（初值估错的鲁棒性）：ADSL 里 R_MAX 初值设 2×真值：753→763 kbps，时延 11→21 ms，丢包 0.0022→0.0178；δ_MIN 设 0.5×真值：速率降到 598 kbps（-21%），时延 8 ms；Wi-Fi 里 R_MAX=2×：时延 45→194 ms，丢包 0.0199→0.0294；R_MAX 初值设为 0.5×会被自动纠正到接近真值 — 第 VII 节 Table III

### Inferences（针对"3 Mbps token-bucket 限速中继上估计器高估容量"）
- URCP 的 R_MAX 用"历史最大的平均发送速率"，没有衰减。对 token bucket 限速器：桶里有令牌时可以短时间用远高于稳态速率的速率通过（突发），R_MAX 会被突发抬高，之后 R_MAX 过高 → 按式 19，工作时延按 sqrt(R_MAX/R_op) 变大。论文承认 R_MAX 高估是"线性/平方根变坏"但不致命。它没有"令牌桶耗尽后 R_MAX 要下调"的机制，所以它自己也不能解决这个问题；这是论文没测的场景（以太网限速那一行不是 token bucket 的详细描述，限速器类型没说）。
- 式 18 的时延项 δ·R 在限速器（丢包型、几乎不排队）上几乎感知不到过载：限速器多余的包直接丢，不抬高时延。论文自己的对策是第 VI-E 节的"丢包控制器取 min"，我们的现有设计同样需要这条独立丢包/到达速率通道，且要区分"随机丢包"（Wi-Fi，不降速）和"限速丢包"（丢包随超过速率而同步出现）。
- β·δ_AVE 项与 k0 中 sqrt(R_MAX/R_AVE) 项可借鉴作"工作时延目标随 R_MAX/R 比例缓慢抬高，而不是固定阈值"，但对短缓冲链路（时延目标 > 缓冲）无效，需靠丢包。
- URCP 把"噪声 δ_MIN"定义为最小值的长期最小，这里的陷阱：δ_MIN 低估会使可达速率按平方下降（低估 2 倍 → 1/4 速率）。我们的 delay-gradient 估计器也应警惕这种单向偏差。
- 论文的工作点在静止时是"满链路、时延≈噪声"，这是视频会议（持续满速率）的假设；远程桌面静止后突发，R_AVE 滑窗会掉得很低，式 16 的 sqrt(R_MAX/R_AVE) 使 k0 变大 → 突发时容忍更大时延。论文没有讨论这种"空闲后突发"情形（我们的推断）。

### Gaps
- 式 17（k2）的精确形式：PDF 的文本抽取把公式分行打乱，我只能确定 "k2 与 R_MAX 成正比、与 sqrt(k0·M·sqrt-ish(R/R_MAX))·RTT_min 成反比" 的大意；要逐字引用需要看 PDF 图像。已保存 PDF 的位置：/root/.claude/projects/-home-user-peerdesk/a4149fae-328b-5bde-8281-bf0aeca8fdf1/tool-results/webfetch-1796554775659-zxismo.pdf（重新下载 URL 见上）。
- 没有 policer / token-bucket 的专门实验；浅缓冲只在理论上提到。
- 滑动窗口的长度、ΔT 的更新周期、包大小、慢启动细节、k0/k2 的实现常数论文没给（我没看到），更新频率未证实。
- 没读 Microsoft 的 URCP 相关专利（按要求跳过）；"Universal rate control mechanism" 专利 9088510 的存在只来自搜索结果，未读。
- 论文没和 LEDBAT 比较（正文表格里只有 TFRC、TCP NewReno、TCP Vegas、WebRTC、UM）；搜索 "LEDBAT" 在正文里没有出现。

## 4. 已发表的 RDP over lossy / 高延迟 / 限速链路测量（2010–2026）

### Takeaway
本轮只做了一次搜索，没找到独立的、有数据的学术论文；能找到的是厂商/博客的定性说法，不能当证据。

### Cited Findings
- 搜索返回的内容均为厂商/经销商解释（TSplus、TruGrid、AirDroid），说 UDP 在低丢包低延迟下好，TCP 在拥塞 VPN、热点、卫星链路上更稳；都没有给测量数据 — [TSplus](https://tsplus.net/en_gb/rdp-over-udp-vs-tcp-performance-tuning-best-practices/)、[TruGrid](https://help.trugrid.com/en/article/trugrid-secure-rdp-rdp-over-udp-hm97ss/)（未读全文，仅搜索摘要，标为未证实、低可信度）

### Inferences
- 这与我们 CLAUDE.md 里已有的 MMSys 2024 数据（Microsoft 的仿真和实测）是同一类证据；独立学术比较 RDP UDP 与 TCP 的论文要另查（建议查 MMSys/NOSSDAV/IMC 的 "remote desktop" "thin client" "cloud gaming" 对比，如 Parsec/Moonlight/RDP/PCoIP 比较研究）。

### Gaps
- 没有找到 2010–2026 有数据的学术论文（帧率/延迟/吞吐）。需要另用 Google Scholar/ACM DL 检索：thin-client / remote display protocol benchmarks (Nieh 等的 thin-client 评测，早于 2010)、cloud gaming 测量（Claypool 等）。未做。
- 没有读 Microsoft Tech Community 关于 RDP 8.0 / RemoteFX for WAN 的博客（预算原因）。
