# Windows RDP 服务端的适应策略、开关、默认值与微软的体验指标

调研日期 2026-12-06。所有 Microsoft Learn 页面均已读原文（WebFetch），页面更新日期 2025-06 至 2026-11。标"未核实"的内容没有读到原文。注意：微软文档现在把 RDP 协议在 AVD 里称为 "Direct Stream (DS)"，旧文档里叫 RDP/RemoteFX。

## 1. 帧率：默认上限、DWMFRAMEINTERVAL、降帧机制

### Takeaway
RDP 默认帧率上限是 30 fps，注册表 `DWMFRAMEINTERVAL=15`（十进制）可把上限提到 60 fps（需重启）。微软只把它定义为"上限"，实际帧率取决于应用和硬件；网络/客户端/服务器跟不上时，靠"跳帧"并分三类记账。微软没有公开"降帧率"的具体算法，只公开了现象和计数器。

### Cited Findings
- 部分远程显示协议（包括 RDP）不支持超过 30 fps。解法：在 `HKEY_LOCAL_MACHINE\SYSTEM\CurrentControlSet\Control\Terminal Server\WinStations` 下新建 DWORD(32 位) `DWMFRAMEINTERVAL`，十进制填 15，重启，最大帧率 60 fps。 — [Frame rate is limited to 30 FPS](https://learn.microsoft.com/en-us/troubleshoot/windows-server/remote/frame-rate-limited-to-30-fps)
- 微软明确说该值"只设上限，不设实际帧率"，实际帧率取决于应用和计算机硬件资源。 — 同上
- 文档说 DS 支持的平均编码时间是 33 ms，因此输入帧率最高 30 fps；平均编码时间应小于 33 ms；用户体验到的帧率常常更低，取决于源多久给 DS 一帧：看视频要满 30 fps，偶尔编辑文档则 Input Frames/Second 很低且不影响体验。 — [Diagnose graphics performance issues](https://learn.microsoft.com/azure/virtual-desktop/remotefx-graphics-performance-counters)
- "只传变化的部分；屏幕无更新则不发更新；客户端窗口最小化则不发图形更新；空闲时流量极小。" — [DS bandwidth requirements](https://learn.microsoft.com/en-us/azure/virtual-desktop/rdp-bandwidth)
- 性能计数器（Performance Monitor 的 "RemoteFX Graphics"，每个会话一个实例）：Input Frames/Second、Output Frames/Second、Frames Skipped/Second (Insufficient Server Resources / Insufficient Network Resources / Insufficient Client Resources)、Average Encoding Time（应 <33 ms）、Frame Quality（输出帧质量占源帧质量的百分比，可能因 RemoteFX 缺网络/服务器资源而降低）、Source Frames/Second（当前不支持，恒为 0）。诊断规则：Output < Input 即在跳帧，看三类 Skipped 计数器定位瓶颈。 — 同上 Diagnose graphics performance issues
- 微软给的缓解手段只有：减少每主机会话数、加服务器资源、降分辨率（网络瓶颈：加带宽、降分辨率；客户端瓶颈：升级客户端、加客户端资源）。即"降分辨率"是微软自己建议的手段，不是自动的。 — 同上
- 服务器侧"跳帧"的原因（ControlUp 的第三方解读，次级来源）：编码器过载（通常是 CPU 高）时跳帧。 — 搜索摘要，未读原文，未核实

### Inferences
- RDP 的"降帧"本质是源帧到编码器之间按资源丢帧（三个来源分别记账），而不是编码器主动降 fps 参数。对我们的借鉴：把"丢帧原因"拆成服务器/网络/客户端三类并分别打点，比单一 fps 更能定位问题。
- 30 fps 上限与"33 ms 平均编码时间"是同一个预算。

### Gaps
- 没有找到微软公开的"网络变差时帧率如何下降、画质/帧率谁先让步"的算法描述。
- 没有找到 DWMFRAMEINTERVAL 在 Windows 11 24H2 / Windows App 上是否仍生效的官方说法（有用户帖子说 23H2 后仍 30 fps，未核实，来自搜索摘要）。

## 2. 组策略（Remote Session Environment）：作用与默认值

策略路径：Computer Configuration > Administrative Templates > Windows Components > Remote Desktop Services > Remote Desktop Session Host > Remote Session Environment（Intune 设置目录里同一路径）。

### Takeaway
默认：色度 4:2:0，RemoteFX Adaptive Graphics 图像质量 Medium，编码配置"由系统按网络条件选择"；AVC444、硬件编码、硬件图形适配器默认都需要显式开启。把画面升到 4:4:4 要同时开"优先 AVC 444"和图像质量 High。

### Cited Findings
- **Configure image quality for RemoteFX Adaptive Graphics**：选项 Medium（默认）、High、Lossless。 — [Parallels RAS 最佳实践（转述 ADMX，次级来源）](https://docs.parallels.com/landing/ras-best-practices-guide/remote-access-configuration/configure-remotefx/general-purpose-remotefx-settings/configure-remotefx-adaptive-graphics)
- **Configure RemoteFX Adaptive Graphics**：选项"Let the system choose the experience for the network condition"、"Optimize for experience (balanced)"、"Optimize to use minimum network bandwidth"；默认由系统按可用网络带宽选最佳体验。 — 同上（次级来源，admx.help 当时返回 HTTP 522，未能核对）
- 默认色度是 4:2:0，"在画质和带宽间取得良好平衡"；用 AVC 编码时可提到 4:4:4，不需要 GPU。做法：启用 **Prioritize H.264/AVC 444 Graphics mode for Remote Desktop connections**，并启用 **Configure image quality for RemoteFX Adaptive Graphics** 设为 **High**，重启生效。验证 4:4:4 只能开 Azure 支持单让微软看遥测，客户端没有可见指示。 — [Increase the chroma value to 4:4:4](https://learn.microsoft.com/en-us/azure/virtual-desktop/graphics-chroma-value-increase-4-4-4)
- GPU 相关：默认 AVD 远程会话用 CPU 渲染、不用 GPU。要 GPU 渲染开 **Use hardware graphics adapters for all Remote Desktop Services sessions**；要 GPU 编码开 **Configure H.264/AVC hardware encoding for Remote Desktop connections**，全屏视频编码开 **Prioritize H.264/AVC 444 Graphics mode…**；只开 Prioritize 不开硬件编码，可能是 CPU 软件 H.264 全屏视频编码。HEVC 另有策略 **Configure H.265/HEVC hardware encoding for Remote Desktop Connections**（路径 …Remote Desktop Session Host > Azure Virtual Desktop，需要 AVD 管理模板）；同时开 AVC 和 HEVC 时优先 HEVC；HEVC 时色度 4:4:4 回落到 4:2:0；HEVC 官方称比 AVC 同画质省 25-50% 码率。 — [Enable GPU acceleration for AVD](https://learn.microsoft.com/en-us/azure/virtual-desktop/graphics-enable-gpu-acceleration)
- 全屏视频编码用 AVC/H.264 不需要 GPU，HEVC 需要有 GPU 的虚拟机；客户端要求：Windows App 2.0.503.0+ 或 Remote Desktop app 1.2.6081+，客户端 GPU 支持 HEVC 4K YUV 4:2:0 解码。 — 同上
- 验证方法：客户端"Connection Information"窗口 > See details > Graphics details > "Codecs Used: HEVC"；事件查看器 RemoteDesktopServices-RdpCoreCDV（经 AVD）或 RdpCoreTs（直连）Operational 日志，Event ID 170 含 "AVC hardware encoder enabled: 1"，Event ID 162 含 "Avc444FullScreenProfile" 或 "HevcProfile"。 — 同上
- 已知问题：有用户报告把图像质量设为 Lossless 后连接失败，设 High 正常（Mac 客户端连 Win10，单一帖子）。 — [Tech Community 帖子](https://techcommunity.microsoft.com/idea/azurevirtualdesktop/unable-to-connect-when-target-pc-image-quality-for-remotefx-is-set-to-lossless/3742290)（只见到搜索摘要，未读原文，未核实）
- Windows 365 也有"修改默认色度值"的文档，路径 learn.microsoft.com/windows-365/enterprise/chroma-value-change-default（只见到标题，未读）。

### Inferences
- 微软的两档思路：默认 4:2:0 + 中等质量省带宽；追求文字清晰要管理员显式切 AVC444 + High。与我们"清晰度最后让步"的立场相反，微软默认偏带宽，但把"清晰优先"做成管理员可选项。
- AVC444 在文字/UI 场景反而更省（见第 4 节表格：网页 6-6.5 Mbps -> 0.9-1 Mbps），因为 AVC444 模式把整屏当视频流编码，而默认模式对图片类内容用的是非视频编码。

### Gaps
- 未读到 ADMX 原文：Select RDP transport protocols、Limit maximum color depth、Configure compression for RemoteFX data 的具体选项与默认值（admx.help 不可达；Microsoft Learn 没有找到对应页面）。这几项请当作未核实。
- 未找到 AVC444 是否在最新 Windows 版本里默认启用的官方说法；上面文档仍说默认 4:2:0，需显式启用。

## 3. AVD 图形数据表：WVDConnectionGraphicsDataPreview 与 NetworkData

### Takeaway
微软用两张表：NetworkData（每 2 分钟，平均 RTT 和可用带宽）和 ConnectionGraphicsData（仅在体验变差时记录，最多每 2 分钟一条，含端到端延迟、编码/解码/渲染耗时、三类跳帧百分比）。好/中/差阈值是公开的，可直接借用。

### Cited Findings
- **NetworkData 表**：列含 EstAvailableBandwidthKBps（连接时间窗内平均估计可用带宽）、EstRoundTripTimeInMs（平均估计 RTT）、CorrelationId、TimeGenerated、_ResourceId 等；会话活跃期间每 2 分钟一条；RTT 与协议无关（TCP 或 UDP 都量）。 — [Analyze connection quality](https://learn.microsoft.com/en-us/azure/virtual-desktop/connection-latency)
- **WVDConnectionGraphicsDataPreview 列**（int 类型除注明）：ClientSkippedFramesPercentage（客户端解码慢导致丢帧%）、ServerSkippedFramesPercentage（服务器忙）、NetworkSkippedFramesPercentage（网络带宽不足），三者取"最后评估时间窗里丢帧最多的那一秒"；EndToEndDelayInMs（窗内最大端到端延迟，从服务器捕获到客户端渲染完成）；CompressedFrameSizeInBytes、EncodingDelayOnServerInMs、DecodingTimeOnClientInMs、RenderingTimeOnClientInMs（这四项都是"端到端延迟最高那一帧"的值）；EstAvailableBandwidthKBps、EstRoundTripTimeInMs；CorrelationId、TimeGenerated、_ResourceId、TenantId、SourceSystem、Type。 — [WVDConnectionGraphicsDataPreview 表参考](https://learn.microsoft.com/en-ca/azure/azure-monitor/reference/tables/wvdconnectiongraphicsdatapreview)
- 端到端延迟定义：服务器编码延迟 + 网络延迟 + 客户端解码延迟 + 客户端渲染时间之和；记录的是窗内最差值。 — Analyze connection quality
- **只在变差时记录**：好的时候不写；任一指标为 Okay 或 Bad 才写，最多每 2 分钟一条。因此它不能当环境基线。 — 同上
- **阈值表**（原文表格）：

  | 指标 | Bad | Okay | Good |
  |---|---|---|---|
  | 丢帧%（低帧率，<15 fps） | >15% | 10%-15% | <10% |
  | 丢帧%（高帧率，>15 fps，原文拼写 "rage"） | >50% | 20%-50% | <20% |
  | 每帧端到端延迟 | >300 ms | 150-300 ms | <150 ms |

  端到端延迟规则：一秒内只要有一帧超过 300 ms 记 Bad；一秒内所有帧都在 150-300 ms 记 Okay。 — 同上
- 该表只覆盖 AVD 图形流，不包含应用自身或 VM（CPU、存储）造成的卡顿，要与 VM 性能指标合用。 — 同上
- Log Analytics 类别还包括 Network 和 Connection Graphics；诊断事件有 Started/Connected/Completed 三个中间状态。 — [AVD diagnostics log analytics](https://learn.microsoft.com/en-us/azure/virtual-desktop/diagnostics-log-analytics)
- **Windows 365 连接质量报告**（Intune 管理中心 > Reports > Cloud PC overview > Connection quality）：列有 RTT（传输层，最近一次连接）、RTT P50（所选日期范围）、可用带宽（最近一次与 P50）、连接网关、Remoting sign-in time (P50)、客户端 IP、协议、UDP Utilization average、设备类型；日期范围 7 或 28 天。 — [Cloud PC connection quality report](https://learn.microsoft.com/en-us/windows-365/enterprise/report-cloud-pc-connection-quality)（该页链接是搜索结果里的 report-remoting-connection 重定向，已读内容）
- 微软自己说连接质量是主观的，报告只提供客观数据，由管理员套自己的标准——报告里没有 Good/Bad 标签。 — 同上

### Inferences
- 微软的设计要点值得借：(1) 三类丢帧归因（客户端/网络/服务器）；(2) 端到端延迟拆成编码/网络/解码/渲染四段，且取"最差一帧"；(3) 只在变差时落盘，省存储但不能做基线；(4) 阈值按帧率分档（低帧率下丢帧容忍度更低：15% vs 50%）。
- 阈值的帧率分档反映微软认为"低帧率场景（文档）每丢一帧都更显眼"。

### Gaps
- 没找到 ConnectionGraphicsData 里"丢帧%"的分母/计算方式、"最后评估时间窗"的具体长度（文档说"2 分钟"）以外的细节。
- 没找到 NetworkData 的 RTT/带宽采样方法（用什么探测、是否测应用层）。

## 4. 带宽需求与降带宽手段

### Takeaway
微软按场景给出 1080p 单显示器的带宽估计，空闲约 0.3 Kbps，文档类 100-500 Kbps，富图形/视频 1-9 Mbps。降带宽靠：只发变化区域、屏幕内容分类、按内容选编码器、渐进编码、客户端缓存、帧率优化，以及连续网络探测的动态分配。

### Cited Findings
- 1080p 桌面未压缩约 8 Mb（原文单位如此），30 Hz 约需 237 Mbps。 — [DS bandwidth requirements](https://learn.microsoft.com/en-us/azure/virtual-desktop/rdp-bandwidth)
- 降带宽技术清单（原文）：Frame rate optimizations、Screen content classification、Content-specific codecs、Progressive image encoding、Client-side caching。 — 同上
- 1080p 单显示器，默认模式 / H.264 AVC444 模式（原文表）：

  | 场景 | 默认 | AVC444 |
  |---|---|---|
  | Idle | 0.3 Kbps | 0.3 Kbps |
  | Word | 100-150 Kbps | 200-300 Kbps |
  | Excel | 150-200 Kbps | 400-500 Kbps |
  | PowerPoint | 4-4.5 Mbps | 1.6-1.8 Mbps |
  | Web 浏览 | 6-6.5 Mbps | 0.9-1 Mbps |
  | 图片浏览 | 3.3-3.6 Mbps | 0.7-0.8 Mbps |
  | 视频（占半屏，30 fps） | 8.5-9.5 Mbps | 2.5-2.8 Mbps |
  | 全屏视频 | 7.5-8.5 Mbps | 2.5-3.1 Mbps |
  — 同上
- 其他流量：心跳约每 5 秒 20 字节；输入多数操作 <100 字节；文件传输/打印用批量压缩，按 zip 压缩率估算。 — 同上
- **动态带宽分配**：不设硬限，持续探测可用带宽和包往返时间，据此动态选择图形编码选项，并给设备重定向等虚拟通道分配带宽；能用满管道，别的应用要网络时迅速退让，通过调整"图像质量、帧率或压缩算法"。 — 同上
- 可选限速：用 Policy-based QoS 的 Outbound Throttle Rate（只对 Shortpath UDP 3390 有效，反向连接 TCP 不支持）；例 `New-NetQosPolicy … -ThrottleRateActionBitsPerSecond 10mb`。 — 同上
- QoS：建议 DSCP 46 (EF)，对 svchost.exe 的 UDP 源端口 3390 打标，只在 Shortpath for managed networks 有效。 — [AVD QoS](https://learn.microsoft.com/en-us/azure/virtual-desktop/rdp-quality-of-service-qos)

### Inferences
- 表里"默认模式"在富图形场景远贵于 AVC444（网页 6x），说明微软默认的位图/RemoteFX 渐进编码在自然图像上低效；而 Word/Excel 反而默认模式更省（因为文字区域用无损位图编码，AVC444 要持续编码视频）。这对我们的"静止文字补清晰 + 动态用视频编码"混合思路是直接的数据支持（块编码做静止文字、视频编码做动态）。
- 文档写的是 AVD 的 DS 协议，未说明独立 Windows RDP（非 AVD）是否同值。

### Gaps
- 微软没公布码率控制器的内部算法（探测频率、降级阶梯、滞回）。
- "Dynamic bandwidth allocation" 一段只有定性描述。

## 5. 传输：Shortpath、URCP、多路径

### Takeaway
微软的 UDP 传输（DS Shortpath）基于其研究院的 URCP（Universal Rate Control Protocol），强调"公平且充分利用链路"；连接流程是先 TCP 反向连接保证可用，再并行用 STUN/ICE 建 UDP，成功后丢掉 TCP。

### Cited Findings
- 默认先建 TCP 反向连接，再尝试 UDP；UDP 成功则丢弃 TCP，否则以 TCP 为后备。UDP 传输"可靠性更好、延迟更稳定"。 — [DS Shortpath](https://learn.microsoft.com/en-us/azure/virtual-desktop/rdp-shortpath)
- Shortpath 的传输基于 URCP，"用主动监测网络状况增强 UDP，提供公平且充分的链路利用，在低延迟/低丢包时按需运行"。研究论文：[URCP: Universal Rate Control Protocol for Real-Time Communication Applications](https://www.microsoft.com/research/publication/urcp-universal-rate-control-protocol-for-real-time-communication-applications/)（只读了链接标题，未读论文，未核实内容）。
- 公网：先 STUN 直连，失败再 TURN 中继（ICE 协调）；NAT 候选包括 UPnP 端口映射、Teredo、IPv6；对称 NAT 用 TURN；同时有多个候选时"first-found"；ICE 选延迟最低的路线；动态 UDP 端口默认 49152-65535，STUN/TURN 端口 UDP 3478，TURN 段 51.5.0.0/16；受管网络默认 UDP 监听 3390。 — 同上
- 连接成功后所有动态虚拟通道（图形、输入、设备重定向）迁到 UDP；多个数据流中 DS 选最快路径；TURN 中继升级时可能掉线，客户端几秒内自动重连。 — 同上
- 安全：TLS over reliable UDP，用主机自生成证书。 — 同上
- 回退的好处与限制：TURN 离客户端远则 UDP 可能回退到 TCP。 — 同上

### Inferences
- 微软的设计与我们一致（TCP 先保可用，UDP 并行升级、中继作为末选）。可借鉴点：升级后把所有通道一起迁移；中继用独立 IP 段便于企业放行。
- 微软的 URCP 论文可能含有码率控制细节，值得单独读（未读）。

### Gaps
- 没读到 "Select RDP transport protocols" 策略原文（选项通常为"仅 TCP/ TCP+UDP"，未核实）。
- 没找到 Windows 11 24H2 / Windows App 2024-2026 的 multipath 或 UDP 改进的官方说明（搜索没覆盖，页面里只出现了"Windows App"客户端版本要求）。

## 6. 文字清晰 vs 帧率：微软怎么说

### Takeaway
微软没有直说"文字清晰优先于帧率"，但文档透露了做法：对静态文字类内容用无损/渐进方式，对视频类内容切换到视频编码；管理员可以通过 4:4:4 + High 换清晰；Frame Quality 计数器明确把"画质"和"帧率"分开记账。

### Cited Findings
- 屏幕内容分类、内容特定编码器、渐进图像编码、客户端缓存，是降带宽五大手段；"视频播放和其他高帧率内容实质是图片幻灯片，DS 动态使用合适的视频编解码器以接近原帧率传送"。 — [DS bandwidth requirements](https://learn.microsoft.com/en-us/azure/virtual-desktop/rdp-bandwidth)
- 默认 4:2:0 是"画质与带宽的平衡"，要更好画质提到 4:4:4。 — [chroma 4:4:4](https://learn.microsoft.com/en-us/azure/virtual-desktop/graphics-chroma-value-increase-4-4-4)
- Frame Quality 计数器：输出帧质量相对源帧质量的百分比，可因缺网络/服务器资源而降低，说明质量降级是内置路径。 — [Diagnose graphics performance](https://learn.microsoft.com/azure/virtual-desktop/remotefx-graphics-performance-counters)
- "画质/帧率/压缩算法"在其他应用争用网络时被动态调整（没写顺序）。 — DS bandwidth requirements

### Inferences
- 微软的降级顺序未公开；从文档只能推出"质量和帧率都可动，分辨率由用户/管理员手动降"。

### Gaps
- 没有找到微软关于"静止后补清晰多久完成"的任何数据或阈值。

## 7. 客户端侧指标与界面

### Takeaway
旧版 RDP 客户端（Windows 8 起）有"连接信息"信号条，按 RTT 和带宽各分四档；新版 Windows App / Remote Desktop app 有 Connection Information 窗口，可展开 "See details" 看 Graphics details（含 Codecs Used）。具体字段未读全。

### Cited Findings
- 全屏时连接栏出现信号强度条图标，点击弹出连接质量和是否启用 UDP。 — [KB 2741624 镜像](https://mskb.pkisolutions.com/kb/2741624)
- 信号条阈值：RTT 4 格 <50 ms，3 格 <150 ms，2 格 <300 ms，1 格 >300 ms；带宽 4 格 >10 Mbps，3 格 >3 Mbps，2 格 >1 Mbps，1 格 <1 Mbps。两者如何合并成一个格数，原文没写。 — 同上
- 控件 API：`IRemoteDesktopClientEvents::OnNetworkStatusChanged(qualityLevel, bandwidth[Kbps], rtt[ms])`，qualityLevel 0=无法判断，1=差，2=一般，3=好，4=优秀，由带宽和 RTT 决定。 — [OnNetworkStatusChanged](https://learn.microsoft.com/en-us/windows/desktop/TermServ/iremotedesktopclientevents-onnetworkstatuschanged)
- 新客户端：全屏时点 DS 连接条里的信号强度图标；窗口模式右键窗口顶部选 Connection Information，再点 "See details"，里面有 Graphics details，其中 "Codecs Used: HEVC"。 — [Enable GPU acceleration](https://learn.microsoft.com/en-us/azure/virtual-desktop/graphics-enable-gpu-acceleration)

### Inferences
- 微软的用户可见指示是"静默的四格信号条 + 点开看详情"，不弹窗打断，与我们的"工具条显示原因、不弹窗"思路一致；但微软没有给出"原因（本机到路由器 vs 公网）"的诊断。
- 阈值（RTT 50/150/300 ms；带宽 10/3/1 Mbps）可直接当对照基线。

### Gaps
- 没读到当前 Windows App 的 Connection Information 完整字段（是否有帧率、带宽、RTT 数值），搜索结果没有证实帧率显示。

## 8. 独立测量（2018-2026）

### Takeaway
没有找到把 RDP、Parsec、HDX、VNC 放在同一网络仿真下的独立公开基准。找到的都是厂商测试或只比两者。

### Cited Findings
- Dizzion（自家协议 FRP 的厂商）用七种网络配置（100 Mbit/s 无损伤到 2 Mbit/s，含丢包和附加 RTT）对比 Windows 11 RDP 与 Windows 365 上的 Citrix HDX：RDP 在丢包下有画面冻结和运动卡顿；HDX 未调优时质量不稳。利益相关方，谨慎对待。 — [Dizzion 博客](https://www.dizzion.com/post/from-lag-to-lightning-independent-score-benchmarking-of-dizzion-frp-vs-microsoft-rdp-and-citrix-hdx)（只见搜索摘要，未读原文，未核实数字）
- 2018 年 PMC 论文比较 ICA/HDX、RDP、VNC、TeamViewer 与 PCoIP — [PMC6320061](https://pmc.ncbi.nlm.nih.gov/articles/PMC6320061)（只见到标题，未读，未核实）
- Puget Systems：Parsec 对工作站性能的影响 — [Puget](https://www.pugetsystems.com/labs/articles/effects-of-parsec-remote-desktop-on-workstation-performance/)（只见标题，未读）
- Workspot 的云桌面基准方法 — [Workspot](https://www.workspot.com/?p=11725)（未读）

### Gaps
- 没有读到任何一篇原文含具体的帧率/带宽/延迟/文字质量数字；以上都需要二次读取才能引用。
- 没有找到 Parsec/VNC 与 RDP 并排的独立数据。

## 本次调研未覆盖或未核实的项目（给写报告的人）
- 组策略 "Select RDP transport protocols"、"Limit maximum color depth"、"Configure compression for RemoteFX data" 的原文和默认值。
- Windows 11 24H2 / Windows App 的 AVC444 默认、HDR、multipath 改进。
- URCP 论文细节。
- 独立基准的原始数字。
