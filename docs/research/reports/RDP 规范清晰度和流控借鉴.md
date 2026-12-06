# 微软 RDP 靠分类编码和帧确认守住画面

微软 RDP 保证清晰的办法不是调一个编码器，而是按内容分类：文字走无损或近无损的路径，视频走 H.264，静止后再补齐细节。流控的核心是"帧确认"：客户端每收完一帧回一个确认，服务端按未确认帧数决定还能不能发新帧。但规范只定义了确认的格式，没有规定窗口多大，也没有公开"网络变差时先降什么"的算法。传输层的拥塞算法同样没有公开：UDP2 规范只写了"基于 URCP 的速率控制"，常数全部留给实现。能读到原文的只有 2013 年的 URCP 论文，它把"链路固有的时延噪声"和"排队时延"分开估计，但论文没测限速器（policer），自己也承认浅缓冲要靠丢包控制器兜底。对 PeerDesk 最直接的启发有两条。第一，三个业内实现（FreeRDP、xrdp、规范里的 RFX 确认）都用"在途帧数"这一个信号限流，并且都给"确认缺失"留了时限兜底，这支持我们候选方案 (4)：由确认驱动的在途上限。第二，微软的带宽探测和 URCP 都没有处理令牌桶，没有现成答案可抄，3 Mbps 中继上估计偏高到 30 Mbps 的问题要靠我们自己的量尺解决。

读法说明：下文"规范原文"指笔记里读到原文的条款；"实现"指 FreeRDP、xrdp 的源码（二者都是 Apache-2.0，笔记里多数经过摘要工具转述，行号未核对）；"推断"是我们从材料里推出来的，不是微软说的；"未核实"的内容保持原样，不当事实用。

## 清晰度：按内容分流，文字走无损，静止后补齐

微软自己的说法是，Windows 8 起服务端在运行时判断内容类型，分文字、合成图像、自然图像、视频四类，每类用专门的编码器，其中"文字是 Windows 里最常见的内容"([RemoteFX Adaptive Graphics 博客](https://techcommunity.microsoft.com/blog/microsoft-security-blog/remotefx-adaptive-graphics-in-windows-server-2012-and-windows-8/247454))。现行 Azure Virtual Desktop（AVD）文档把流程写得更具体：先判断有没有视频，再看增量变化、运动、缓存命中，再由分类器分文字和图像，文字用专门的文字编码器；文档称平均约 **80% 的图形数据是文字**，并明说全屏视频编码"在以文字为主的屏幕上比混合模式差"([AVD graphics encoding](https://learn.microsoft.com/en-us/azure/virtual-desktop/graphics-encoding))。这等于微软公开承认：纯 H.264 编码文字不划算。分类器的特征和阈值没有公开，Windows 的编码器闭源，所以"怎么分"我们学不到，只能学"要分"。

下表把规范里的几种编码并排，帮助看清各自分工。术语第一次出现时说明：EGFX 指 MS-RDPEGFX，即 RDP 8 起的"图形管线扩展"，规定了表面、缓存、编码和帧确认；ClearCodec 是 EGFX 里的无损编码，专门对付文字和界面。

| 编码 | 性质 | 怎么保文字清晰 | 来源与状态 |
|---|---|---|---|
| ClearCodec | 无损，不做变换 | 三层：残差游程、竖条（V-bar）缓存、字形缓存。文字的竖列和字形会重复，重复内容只发缓存索引 | 三层结构见 [规范](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpegfx/23253264-20f7-4a85-b6b4-023ca955cb3f)；缓存大小（竖条 32768、字形 4000 项）来自 [FreeRDP clear.c](https://raw.githubusercontent.com/FreeRDP/FreeRDP/master/libfreerdp/codec/clear.c)，规范里字形缓存部分未读 |
| Planar / NSCodec | 近无损，分平面游程，可选色度降采样 | 亮度从不降质，色损只作用于 Co/Cg 色差平面 | [MS-RDPEGDI](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpegdi/9b422f69-8e05-4c6d-b6fb-fa02ef75a8f2)；Windows 实际是否用它走文字路径，未核实 |
| 渐进式 RemoteFX | 64×64 小波变换块，可逐级细化到无损 | 先发粗的，后发的升级块只带增量比特，不重发粗层 | [规范 3.1.8.1](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpegfx/219ffb6f-4c86-4dd9-bf13-79b29af9ae99)；微软的桌面背景例子：第一步压缩 77 倍，第四步最终 15 倍；画面在细化中途变了，低质量的那版直接作废 |
| AVC420 | H.264 4:2:0 | 带"区域矩形"，只有这些矩形里的内容有效，其余保留旧像素；每个矩形带 QP 和一个"渐进"位 | [规范 2.2.4.4.1](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpegfx/c4a67f2c-06a9-4ea6-b043-f708e7f57db8)；规范写明这些元数据"仅供参考"，客户端解码不用它 |
| AVC444 / v2 | 两路 4:2:0 合成 4:4:4 | 主视图放亮度和降采样色度，辅助视图放被丢掉的色度；两路同一编码器编、同一解码器解 | [规范 2.2.4.5](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpegfx/844018a5-d717-4bc9-bddb-8b4d6be5dd3f) |

AVC444 对我们最有用。它的 2 位字段 LC 允许只发主视图（LC=1，"对应的色度帧在以后需要时再发"）或只发色度（LC=2，必须与之前解出的亮度合成），这是规范明文允许的"先出亮度，静止后补色度"（规范原文）。微软发这个编码的动机写在博客里：普通 4:2:0 的文字有"光晕"，AVC444 能用 4:2:0 硬件编解码器做出 4:4:4 的文字([RDP 10 AVC 博客](https://techcommunity.microsoft.com/t5/microsoft-security-and/remote-desktop-protocol-rdp-10-avc-h-264-improvements-in-windows/ba-p/249588))。Windows 服务端何时选 LC=0/1/2 没有公开，"静止后补色度"是我们对规范的读法，不是微软承认的策略（推断）。AVC444 两个版本的样本排布公式在规范里是图片，笔记里的公式来自 FreeRDP 代码的转述，实现前要对源码重核。

微软给过一组有用的带宽数据：1080p 单显示器，默认模式对 AVC444 模式([DS 带宽文档](https://learn.microsoft.com/en-us/azure/virtual-desktop/rdp-bandwidth))。Word 100–150 对 200–300 kbps，Excel 150–200 对 400–500 kbps，但 PowerPoint 4–4.5 对 1.6–1.8 Mbps，网页浏览 **6–6.5 对 0.9–1 Mbps**，视频 8.5–9.5 对 2.5–2.8 Mbps。读法（推断）：纯文字、静止的办公内容，无损位图路径更省；一旦画面里有图片和动态，H.264 全屏编码省得多。这直接支持"静止文字走精确重复或块路径，变化内容走视频编码"的混合思路，也是 Folio 编码阶段 0（任务 #108）要用自己的语料验证的假设。微软的数字没有方法说明，不能当对标，只能当方向。

清晰度的默认立场和我们相反。微软默认色度 4:2:0、图像质量"中"，管理员必须同时启用"优先 AVC 444"和图像质量"高"才得到 4:4:4 文字([4:4:4 文档](https://learn.microsoft.com/en-us/azure/virtual-desktop/graphics-chroma-value-increase-4-4-4))；客户端没有"当前是不是 4:4:4"的可见提示。微软偏带宽，把清晰做成开关；PeerDesk 的目标是清晰第一。微软的降级顺序没有公开：文档只说带宽动态调整"图像质量、帧率或压缩算法"，没写谁先让([DS 带宽文档](https://learn.microsoft.com/en-us/azure/virtual-desktop/rdp-bandwidth))，降分辨率文档建议由管理员手动做([图形性能计数器](https://learn.microsoft.com/azure/virtual-desktop/remotefx-graphics-performance-counters))。没有找到任何微软数据说静止后多久补清晰。

## 流控：以帧为单位确认，窗口大小留给实现

EGFX 的流控从"帧"开始。服务端用 StartFrame 和 EndFrame 把一组命令包成一个逻辑帧。客户端收到 EndFrame 后必须回 FrameAcknowledge，除非已经关闭确认。确认里有三个字段：queueDepth（客户端已缓冲、还没处理的图形消息字节数）、frameId、totalFramesDecoded（累计解码帧数）([规范 2.2.2.13](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpegfx/0241e258-77ef-4a58-b426-5039ed6296ce))。queueDepth 取 0 表示"没有这个信息"，取 0xFFFFFFFF 表示客户端以后不再确认。服务端维护"未确认帧"列表，EndFrame 发出后帧号必须加入列表([3.2.1.2](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpegfx/5bd8ea57-60b9-4488-a21d-b93671102bbe)，3.2.5.12)。关键的缺口：规范里没有找到"未确认帧最多允许几个"的条文，笔记也没读到 3.2.5 里"处理收到的确认"一节，这个窗口是实现自己定的。更老的 MS-RDPRFX 有类似机制，能力集里的 maxUnacknowledgedFrameCount 只是双方互相给的"提示"，并警告服务端发得比客户端声明的多，客户端"可能被压垮"([MS-RDPRFX 2.2.1.3](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdprfx/e4d498fd-822b-408d-b8b3-1c216f21265b))。

同类实现把这个窗口做得很简单。FreeRDP 的 shadow 服务端按"在途帧数 = 当前帧号 - 最近确认帧号"算，在途帧多于 1 就把帧率按 `maxFps/(在途+1)` 压下去，否则每次加 2，下限 1；暂停确认等于不限流；从没确认过的客户端每 2 秒仍放行一帧，防止死锁([shadow_encoder.c](https://raw.githubusercontent.com/FreeRDP/FreeRDP/master/server/shadow/shadow_encoder.c)、[shadow_client.c](https://raw.githubusercontent.com/FreeRDP/FreeRDP/master/server/shadow/shadow_client.c)，摘要转述，函数体 `gfx_must_wait` 未读全)。xrdp 的规则是"已发帧号减客户端最新确认帧号 ≥ frames_in_flight 就不放行新帧"，缩放窗口时一次性释放所有等待帧([xrdp_mm.c](https://raw.githubusercontent.com/neutrinolabs/xrdp/devel/xrdp/xrdp_mm.c))，`frames_in_flight` 的默认值没读到，未核实。两家都忽略 queueDepth 的字节数，只用帧数。推断：业内实际只用"在途帧数"这一个信号，queueDepth 这个"客户端积压字节"只是规范里留着的第二个信号，没人拿它做控制。

另一类信号是微软的运维指标。AVD 把跳帧按原因记三类：服务器资源不足、网络资源不足、客户端资源不足；平均编码时间应小于 33 ms；输出帧率低于输入帧率就是在跳帧([图形性能计数器](https://learn.microsoft.com/azure/virtual-desktop/remotefx-graphics-performance-counters))。云端表里除此之外还有端到端延迟，等于编码、网络、解码、渲染四段之和，取窗口内最差的一帧，阈值也公开了：端到端延迟 150 ms 以下为好，超 300 ms 为差；低帧率（15 fps 以下）丢帧超 15% 为差，高帧率超 50% 为差([连接质量分析](https://learn.microsoft.com/en-us/azure/virtual-desktop/connection-latency))。这张表只在变差时才记录，所以不能当基线。EGFX 还有可选的 QoE 确认，把"解码耗时"（timeDiffSE）和"渲染耗时"（timeDiffEDR）分开报，但规范称仅供调试，xrdp 直接忽略它([规范 2.2.2.21](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpegfx/17aaf205-23fe-467f-a629-447f428fdda0))，所以不能说业内用它做控制。

帧率方面，RDP 默认上限 30 fps，注册表 DWMFRAMEINTERVAL=15 可提到 60；微软明说它只设上限([微软说明](https://learn.microsoft.com/en-us/troubleshoot/windows-server/remote/frame-rate-limited-to-30-fps))。"网络差时降帧率而不降画质"没有找到任何微软原文，这个问题笔记里明确标为没找到，不能当结论。

带宽探测在更底层的 MS-RDPBCGR 自动探测里：服务端发一串数据，客户端回报字节数和时间差，带宽按 `字节×8/时间差` 算，RTT 用时间戳配对算([3.3.5.14](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpbcgr/b716fd9a-5a0b-4970-b5d0-f1be451408b7))。规范只定义测量，不规定服务端拿结果做什么。微软博客称它用来估算"保持管道充满又不增加延迟所需的数据量"，大致等于瓶颈容量乘 RTT，视频码率也靠它设定([RemoteFX for WAN 博客](https://techcommunity.microsoft.com/t5/microsoft-security-and/remotefx-for-wan-overview-of-intelligent-and-adaptive-transports/ba-p/247478))。这是一次性的包串测速，同样会被令牌桶的突发骗。最后，Suppress Output 是客户端最小化时让服务端整体停发的开关，恢复时某些服务端需要连发"关、开"两个 PDU 才触发整屏刷新([MSDN 2.2.11.3.1](https://msdn.microsoft.com/en-us/library/cc240648)，只见到摘要)，说明恢复路径要有明确的"全量补发"语义。

## 传输：从 NewReno 到 URCP，图形仍走可靠 UDP

RDP 的 UDP 传输分两代。MS-RDPEUDP（协议版本 1、2）是类 TCP 的数据报传输：可靠模式持续重传，"有损"模式不重传；拥塞控制只要求"某种形式"，"任何 NewReno 变体都可以"，靠接收端的 CN 标志和发送端的 CWR 标志，每个 RTT 最多反应一次([3.1.1.8](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpeudp/dee0ec22-a3d5-4b22-909b-6bcd2e6587e8))。它的 FEC（前向纠错）是 GF(256) 域上带柯西系数的线性码，不是文档里常说的 XOR，但一个 FEC 包只能恢复所覆盖范围内的 1 个源包；重传超时下限 500 ms（版本 1）或 300 ms（版本 2）([MS-RDPEUDP PDF](https://winprotocoldoc.z19.web.core.windows.net/MS-RDPEUDP/%5bMS-RDPEUDP%5d.pdf)，3.1.1.6、3.1.6.1)。一次尾部丢包就停半秒，对远程桌面是灾难（推断）。笔记的某一份曾写"FEC 是不是 XOR 未核实"，另一份读了 PDF 全文，这里以后者为准。

MS-RDPEUDP2（协议版本 3 起，2018 年起）换成了"基于 URCP 的速率控制"，目标是更高的带宽份额、更小的时延抖动和与其他流公平([UDP2 规范](https://winprotocoldoc.z19.web.core.windows.net/MS-RDPEUDP2/%5bMS-RDPEUDP2%5d.pdf)摘要、1.3)。但规范只给骨架：环形窗口、丢包判定两条（乱序超过阈值、超时），重传是"换新序号重发同一份数据"，没有 NACK；ACK 里带每包到达时间戳、ACK 发出间隔和合并确认的包间隔，足够发送端重建每包到达间隔，这与 TWCC（WebRTC 的逐包到达反馈）同类；默认延迟确认最多 8 个包、超时 RTT/2。拥塞控制器的公式和常数一概没写。UDP2 是否原样用论文的参数，没有任何原文证实。已公开的 AVD Shortpath 文档只说传输"基于 URCP"，TLS 跑在可靠 UDP 上，连接成功后所有动态虚拟通道（图形、输入、设备）都迁到 UDP([Shortpath](https://learn.microsoft.com/en-us/azure/virtual-desktop/rdp-shortpath))。推断：图形在生产里走的是"可靠 UDP 加更好的拥塞控制"，而不是有损图形。2013 年博客里"尽力而为用于音视频"的设想没有落到图形上([WAN 博客](https://techcommunity.microsoft.com/t5/microsoft-security-and/remotefx-for-wan-overview-of-intelligent-and-adaptive-transports/ba-p/247478))。这和我们的方向不同：我们是数据报加 NACK、FEC 和 250 ms 帧期限，不保序、不无限重传。

URCP 论文是唯一能读到算法的材料（Xie 等，MSR-TR-2013-64，[页面](https://www.microsoft.com/en-us/research/?p=165007)、[PDF](https://www.microsoft.com/en-us/research/wp-content/uploads/2016/02/msrtech-report.pdf)）。核心思路：运行时延 = 传播 + 噪声 + 排队，Wi-Fi、蜂窝上噪声很大，不能把"时延高于最小值"全当排队。它的速率更新式是 ΔR = k2(k0 − δ·R)ΔT，其中 k0 随 R_MAX（历史最大平均速率）和 δ_MIN（历史最小时延度量）自动调整，稳态落在"满带宽、几乎无排队"。参数 β=0.8、M=100 都"通过实验设定"。论文的表 II 里，URCP 与 WebRTC 的对比有意思：Cable 上 URCP 约 991 kbps、WebRTC 只有约 293 kbps 且丢包 12%；4G 上 URCP 约 1492 kbps 对 640 kbps；但 Wi-Fi 上 URCP 的时延（41 ms 对 16 ms）和丢包（2.5% 对 0.2%）都比 WebRTC 差，吞吐高 12%（论文原表）。这是 2013 年的视频会议实验，WebRTC 版本是早期 GCC，不能当今天的对标。论文也给出两条警告：δ_MIN 低估一倍，可达速率降到容量的四分之一；R_MAX 高估，时延按平方根增长。

## 3 Mbps 限速中继上的高估：RDP 和 URCP 暗示什么

先说背景。PeerDesk 的帧级估计器在 3 Mbps 令牌桶限速、浅队列、尾部丢弃的中继上把容量估高到最多 30 Mbps。仓库文档（`V1-framecc.md`、`V1-sendgate.md`）里已有一个同类现象：12-05 公网实测，出口设备像一个 10 ms 节拍、桶深约 3 个包、约 20 Mbps 的令牌桶，把小帧的到达跨度拉长，估计被拉低；仿真复现之后，业内做法被列为"小帧只当下界"。这次是反方向的失败：令牌桶的初始突发让包串快速通过，估计被推高。（此条的具体机制是 PeerDesk 内部的判断，不在 RDP 材料里。）

以下全部是推断，RDP 的公开材料没有直接讨论限速器。URCP 论文引言把 traffic policer 列为造成"噪声"的中间盒，却没有任何限速器实验，浅缓冲只在 VI-E 节作为理论例子出现，论文的对策是"每个拥塞信号一个控制器，实际速率取最小值"，让丢包控制器压住无界增长的时延控制器。URCP 的 R_MAX 是历史最大值，没有衰减，令牌桶的突发会把它抬高，之后没有机制把它拉回；式 18 的时延项在限速器上几乎感知不到过载，因为限速器直接丢包而不排队。所以 URCP 本身也解决不了这个问题。微软自动探测的包串测速同理会被突发骗，没有回避手段。

RDP 的帧确认限流在这里提供了另一种思路。它不依赖容量估计：在途帧数超过窗口就不发，窗口由确认回来的速度自然约束，所以它"自带时钟"。对限速器，被丢的帧不会被确认，在途帧堆满，发送端被迫停，不需要先知道限速值。但规范没有定窗口多大，FreeRDP 把窗口压到 1 帧左右，意味着吞吐上限 ≈ 一帧大小 / RTT，对大帧会很保守，我们的"清晰第一"目标未必能接受（推断）。另外，PeerDesk 现有的 QUIC 安全网窗口是"4 × 最近最大送达速率 × 往返"（`V1-sendgate.md` §2.1 引用 `crates/net/src/safety.rs`），用的是最大值，同样会被令牌桶的初始突发抬高，4 倍又很宽松，所以它挡不住这次高估。下表按这些材料评估四个候选，结论是推断，需要用数据验证。

| 候选 | RDP 材料的支持 | 优点 | 风险或不足 |
|---|---|---|---|
| (1) 中继通告每会话上限 | 无。最接近的是微软的 QoS 限速只对 Shortpath UDP 有效，且是管理员配置的 | 对自己的中继确定、成本最低；也让用户界面能诚实地说明"中继限速" | 只覆盖自己的中继；12-05 那种路径上第三方的限速器它看不到；中继改限速要有同步机制 |
| (2) 限速器检测，类似 BBR v1 的长期带宽 | 无。URCP 只有"丢包控制器取最小值"这一句原则 | 覆盖任何限速器，包括直连路径上的 | BBR 的检测细节不在本批笔记里，需另读原文；检测要时间，起步 2 秒内可能已经高估；要区分限速丢包和 Wi-Fi 随机丢包 |
| (3) (1) 和 (2) 都做 | 同上 | (1) 秒级给确定值，(2) 兜底未知设备 | 两路信号冲突时的优先级要写成状态机 |
| (4) 确认驱动的在途上限 min(估计×RTT, 近期送达×1.5–2) | 间接：RDP 三类实现都用在途数限流并留时限兜底；URCP 也要"实际速率取 min" | 不依赖先识别限速器；直接约束队列与丢包 | "近期送达"若用最大值同样被突发抬高，要用短窗口平均或衰减；空闲后突发时"近期送达"很低，会卡住爆发，要有 ALR 式豁免（已有空闲探测）；系数 1.5–2 未经数据验证 |

我的判断（推断，不是微软的结论）：先做 (4)，因为它与业内实现一致、不需要识别限速器，且能直接用在途上限卡住"估计 30 Mbps、实际 3 Mbps"这种持续偏差；(1) 作为便宜的提示叠加，让中继会话从第一帧就不高估；(2) 在 (4) 稳定、有量尺之后再做，需要先补读 BBR 的检测原文。量法：先在仿真里补"令牌桶 3 Mbps、浅队列、尾部丢弃"场景（`V1-sendgate.md` §4 的"按拍放行"部件已有类似量尺可扩展），指标是估计与真实上限之比、超过上限的时间占比、排队丢包数、冻结次数；门槛先不定，等拿到基线再按"只升不降"写入。改完要跑 144 次配对和大屏 Wi-Fi 场景（`light_activity_on_wifi_keeps_the_rate`），确认窄带冻结和 0.5 秒内清晰不退步，12 个种子按均值加两倍标准误判。

## 对 PeerDesk 的借鉴

下表按"RDP 机制 → 我们现状 → 判断"排列。"已在做"的来源是仓库的 `HISTORY-clarity-latency.md`、`V1-framecc.md`、`V1-sendgate.md` 和 `industry-lowlatency-hevc-avc444.md`。对标说明：RDP 与 Parsec、ToDesk 的独立并排基准没有找到，只找到一份利益相关的厂商博客（Dizzion，称 RDP 在丢包下冻结，数字未核实），所以"与 Parsec 一档的差距"本报告不能给，缺口照实写明。

| RDP 机制 | PeerDesk 现状 | 判断 | 理由与下一步，怎么量 |
|---|---|---|---|
| AVC444 的 LC=1 先亮度、LC=2 静止后补色度 | 没有。v1 只做 H.264 4:2:0，AVC444 排在 v1 之后 | 借鉴 | 不需要新编解码器，直接针对彩色文字。专利情况未核实：这种"两路 4:2:0 拼 4:4:4"的做法微软可能有专利，落地前要查清。下一步：Windows 主机配 Windows 控制端先做，辅助视图只在静止时补，先用 FreeRDP 源码核对样本排布。量法：停下后 0.5 秒内清晰的阶段数、显示 PSNR p10（再加文字区域指标，目前没做）、辅助视图的字节和编码耗时 |
| 内容分类 + 无损文字路径（ClearCodec 的字形和竖条缓存） | 块编码曾失败（1080p 首帧 3.9 MB），只做对照；Folio 阶段 0（#108）待做 | 借鉴，只做验证 | 微软的数据只能给方向，不能比较。下一步：#108 的无损语料里量精确重复和字典的理想比特数，对比 x264/x265/SVT-AV1。量法：文字区域每块的位数、静止补清晰所需字节 |
| 渐进式 RemoteFX：粗层先发，增量升级，画面变了就作废 | 已在做近似：QP 表、逐级补清晰、静止 200 ms 判定；一步补到位变体 C 因冻结和等待显著更差被否 | 已在做；DWT 不适合 | 小波编码与硬件 H.264 管线不匹配。可借的"每块升级到第几级、变了就作废"我们已有 QP 表。无新动作 |
| FrameAcknowledge 与在途帧窗口，含暂停和 2 秒兜底 | 有到达报告（TWCC 类）和帧级测量；V1-1 的"在途帧准入"在做（#96） | 借鉴 | 把"确认缺失"做成有时限、有结论的状态，与 CLAUDE.md 的状态机原则一致。结合候选 (4) 落地。量法：同上 3 Mbps 场景指标，外加"确认超时放行"的次数写进日志 |
| 三类跳帧归因（服务器、网络、客户端）+ 端到端四段 + 取最差帧 + 按帧率分档的阈值 | 已有按阶段时间戳的报告（M1，#92）；工具条显示原因和建议 | 借鉴 | 下一步：把跳帧原因和微软的 150/300 ms、15%/50% 阈值写进会话记录作参考线，不当门槛。量法：归因覆盖率，即异常帧能被归到一类的比例 |
| QoE 确认拆解码耗时与渲染耗时 | 已有分段时间戳 | 已在做 | 确认接收端报告里"解码"与"显示"分开、且在发送端用得上 |
| 连接质量信号条：RTT 50/150/300 ms，带宽 10/3/1 Mbps | 工具条显示原因，不弹窗 | 借鉴作基线 | 阈值来自 [KB 2741624 镜像](https://mskb.pkisolutions.com/kb/2741624)，两者怎么合成格数原文没写。我们的诊断更细（区分本机到路由器与公网），不照搬 |
| UDP2 的 ACK 带每包到达时间戳和 ACK 发出间隔 | T3 已做 TWCC 类到达报告 | 已在做 | 核对我们是否扣除接收端的批量读包延迟，类似 sendAckTimeGap，量法：对照 12-05 的 10 ms 闸门记录，看估计偏差 |
| URCP 的噪声和排队分离，δ_MIN 低估的警告 | 帧级估计 + RFC 3550 路径抖动门 | 部分借鉴 | 不适合当主算法：它不处理限速器，且按持续满速率设计，远程桌面是静止后爆发。可借"δ_MIN 单向低估会平方放大"的警告：给估计器的最小值加衰减上限 |
| 速率取 min（每个信号一个控制器）| 有安全网，估计与丢包分开 | 借鉴 | 对应候选 (3)。写成状态机，每个信号只表示一件事 |
| 包串测速的自动探测（带宽 = 字节/时间差） | 起步探测和空闲探测，帧级测量 | 不适合当主测量 | 突发、整形都能骗它，我们 12-05 的闸门和现在的令牌桶都是实例。只留作起步参考 |
| NewReno 加 CN/CWR（EUDP v1） | 不是 | 不适合 | 只看丢包，不区分随机丢包与拥塞，与我们"随机丢包不降码率"相反；500 ms 重传下限不能接受 |
| FEC：单校验包，每块恢复 1 个源包 | 已有 RS 纠删码，冗余 = max(档位, 3×实测丢包)，上限 33% | 已在做，更强 | 无动作 |
| Shortpath 的可靠 UDP 承载图形 | 数据报加 NACK、FEC、250 ms 期限 | 不适合 | 保序可靠传输在丢包时队头阻塞，我们的实时层是为"过期帧直接丢"设计的 |
| ICE/STUN/TURN，先 TCP 保可用再升 UDP，升级后所有通道一起迁；区域化中继 | 已做打洞、中继、中继到直连的升级 | 已在做 | 微软的 TURN 是客户端就近区域，对我们的中继选址和成本有参考价值，也是候选 (1) 的位置 |
| MS-RDPEMT 多通道，图形和输入分开 | 终端和文件各用单独 P2P 连接（#115），通道优先级输入最高 | 已在做 | 无动作 |
| Suppress Output 与 Refresh Rect | 没有明确的"接收端不可见"状态 | 借鉴，优先级低 | 下一步：窗口最小化或不可见时停发，恢复时走整屏关键帧，不依赖增量。量法：不可见期间流量，恢复后首帧到清晰的时间 |
| SurfaceToSurface 复制滚动、位图缓存 | 没有 | 暂不做 | 微软没有给任何滚动带宽数据，只有 2013 年前后的二手"约 25%"；用 H.264 时复制像素会让编码器参考帧与屏幕不一致（推断）。等 #108 的量数据再说 |
| 帧率默认 30，可到 60 | 60 fps 路径（#109） | 无需借鉴 | 对标：我们的上限高于 RDP 默认值，但这不是清晰度指标 |

## 结论

读完最大的修正是：微软公开的东西比外界想象的少。规范给的是消息格式和术语，帧确认的窗口、降级顺序、拥塞常数、编码器选择逻辑这些真正决定体验的部分都留在闭源实现里，能读到原文算法的只有一篇 2013 年的 URCP 论文。所以"对标 RDP"在传输层只能对标思路，不能对标数字；在清晰度上，AVD 文档里"文字约占 80%、全屏视频在文字上更差"这一条公开证据，对 PeerDesk 的混合编码路线最有价值，值得在 #108 里用自己的语料去证实或否定，而不是引用微软的带宽表。

对当前的限速中继问题，RDP 没有现成答案，但它指出了一个方向：限流信号用确认驱动的在途数，不要只靠容量估计，并且每个等待状态都有时限。这条与我们"一个信号只表示一件事"的原则一致。下一步最值得做的是先把"3 Mbps 令牌桶、浅队列、尾部丢弃"补进仿真量尺，量出现状基线，再逐个验证候选 (4)、(1)、(2)；BBR 的限速器检测细节本批笔记没有，要另读原文，再请更强的模型独立审一遍设计。

## 附：这批笔记里没有核实或没找到的

规范 3.2.5 里"处理收到的 FrameAcknowledge"一节、FreeRDP `shadow_client_gfx_must_wait` 函数体和 xrdp `frames_in_flight` 默认值未读到；UDP2 脚注里 Windows 的实现行为、拥塞控制常数、是否有 FEC 或有损模式未核实；URCP 公式 17（k2）排版损坏，要看 PDF 图像；微软相关专利按要求没读，是否可读属法律问题，请产品负责人定；组策略"Select RDP transport protocols""限制颜色深度""压缩 RemoteFX 数据"的原文和默认值未核实；"网络变差时微软先降帧率还是画质"没有原文；2010–2026 间独立的 RDP 对比论文和基准没有找到。
