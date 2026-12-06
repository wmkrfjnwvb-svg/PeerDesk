# RDP 图形管线（MS-RDPEGFX）与帧确认流控

说明：每条事实都标了来源。网页抓取经过小模型摘要，标"逐字"的是页面原文引用；其余为摘要。没读到原文的放在 Gaps，标"未核实"。本轮约 20 次工具调用，范围较大，命令集和缓存槽数、微软博客部分没覆盖到。

## 帧确认 RDPGFX_FRAME_ACKNOWLEDGE_PDU 和 QoE 确认（队列深度、暂停确认）

### Takeaway
客户端每收到一个 EndFrame 就回一个 FrameAcknowledge（cmdId 0x000D），带 queueDepth（客户端已缓冲未处理的字节数）和 totalFramesDecoded；queueDepth=0xFFFFFFFF 表示客户端不再回确认。服务端维护"未确认帧"列表。规范本身只定义了字段和列表，没有规定服务端允许多少未确认帧；这个窗口大小是实现自己定的（FreeRDP shadow、xrdp 各有一套）。

### Cited Findings
- FrameAcknowledge 必须是对 EndFrame 的响应，"unless the client has opted out"；header.cmdId=0x000D，flags=0；字段顺序 header(8B)、queueDepth(4B)、frameId(4B)、totalFramesDecoded(4B) — [MS-RDPEGFX 2.2.2.13](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpegfx/0241e258-77ef-4a58-b426-5039ed6296ce)（逐字）
- queueDepth 取值：QUEUE_DEPTH_UNAVAILABLE=0x00000000（没有客户端缓冲字节数信息）；0x00000001-0xFFFFFFFE 为客户端已缓冲、未处理的图形消息字节数；SUSPEND_FRAME_ACKNOWLEDGEMENT=0xFFFFFFFF 表示客户端不再发 FrameAcknowledge。客户端可以重新开启：在响应某个 EndFrame 时发一个 queueDepth 在 0..0xFFFFFFFE 的确认 — 同上（逐字）
- frameId 是被确认帧的 ID（来自 StartFrame 2.2.2.11 和 EndFrame 2.2.2.12）；totalFramesDecoded 是连接建立以来客户端已解码的帧总数 — 同上（逐字）
- 服务端 ADM 元素 "Unacknowledged Frames"（3.2.1.2）：已发给客户端但未被 FrameAcknowledge 确认的逻辑帧（按 frameId）列表；帧边界由 StartFrame/EndFrame 定义 — [3.2.1.2](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpegfx/5bd8ea57-60b9-4488-a21d-b93671102bbe)（逐字）
- 3.2.5.12 发送 EndFrame：EndFrame.frameId SHOULD 等于最近发送的 StartFrame 的 frameId；EndFrame 发出后，frameId MUST 加入 Unacknowledged Frames — [3.2.5.12](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpegfx/6eabf692-65fd-4e5e-94ee-137f799db971)（逐字，抓到的页面只有这两句）
- RDPGFX_QOE_FRAME_ACKNOWLEDGE_PDU（cmdId 0x0016，flags=0，可选）：字段 frameId(4B)、timestamp(4B)、timeDiffSE(2B)、timeDiffEDR(2B)。仅用于信息和调试；如果客户端没收到 v10/10.2/10.3/10.4/10.5/10.6/10.7 的能力集，则不得发送 — [2.2.2.21](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpegfx/17aaf205-23fe-467f-a629-447f428fdda0)（逐字）
  - timestamp：客户端开始解码 StartFrame 的时刻（毫秒）；第一个时间戳隐含定义原点，服务端自己处理回绕。
  - timeDiffSE：解码 StartFrame 到解码 EndFrame 之间的毫秒数（即解码耗时）；超过 65 秒 SHOULD 填 0。
  - timeDiffEDR：解码 EndFrame 到该逻辑帧所有命令渲染完成之间的毫秒数（即渲染/呈现耗时）；超过 65 秒 SHOULD 填 0。
- 旧机制 MS-RDPRFX TS_FRAME_ACKNOWLEDGE_CAPABILITYSET（capabilitySetType 0x001E）：字段 maxUnacknowledgedFrameCount(4B)。服务端发 0 只表示"我能处理确认"；非 0 是给客户端的提示，表示服务端愿意接受的在途确认数。客户端发的值是"客户端能缓冲多少在途帧"的提示；"如果服务端选择在途帧多于此数，客户端可能被帧数据压垮"；客户端 MAY 发 0 但应避免，因为几乎没有信息量 — [MS-RDPRFX 2.2.1.3](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdprfx/e4d498fd-822b-408d-b8b3-1c216f21265b)（逐字）。注意这在 MS-RDPRFX 里，不在 MS-RDPBCGR；搜索结果中它的确认 PDU 是 TS_FRAME_ACKNOWLEDGE_PDU（[2.2.3.1](https://msdn.microsoft.com/en-us/library/gg723438.aspx)，页面本身未读）。
- FreeRDP shadow 服务端的规则（`server/shadow/shadow_encoder.c`，行号来自摘要，未逐行核对）— [源码](https://raw.githubusercontent.com/FreeRDP/FreeRDP/master/server/shadow/shadow_encoder.c)：
  - 在途帧数 `shadow_encoder_inflight_frames`（约 42-56 行）：`queueDepth == SUSPEND_FRAME_ACKNOWLEDGEMENT` 时返回 0（暂停确认 = 不限流）；`lastAckframeId > frameId` 返回 1；否则 `frameId - lastAckframeId`。
  - 帧率自适应 `shadow_encoder_create_frame_id`（约 58-86 行）：在途帧 > 1 时 `fps = (100 / (inFlight + 1) * maxFps) / 100`，上限 maxFps；否则 `fps += 2`，上限 maxFps；下限 1。初始 fps=16（约 600 行 reset）。
  - 另有 `maxInFlight`，环境变量 `FREERDP_SHADOW_GFX_FRAMES_IN_FLIGHT`（<=1000，0 关闭），注释说"like xrdp's XRDP_GFX_FRAMES_IN_FLIGHT"（约 728-740 行）。
- FreeRDP `server/shadow/shadow_client.c`（摘要，函数名而非行号）— [源码](https://raw.githubusercontent.com/FreeRDP/FreeRDP/master/server/shadow/shadow_client.c)：
  - `shadow_client_common_frame_acknowledge` 记录 `lastAckframeId`、`lastAckTick`、`everAcked`；RDPGFX 路径另存 `queueDepth = frameAcknowledge->queueDepth`；旧的 surface 命令路径把 queueDepth 重置为 QUEUE_DEPTH_UNAVAILABLE。
  - `shadow_client_gfx_must_wait()` 的注释：最多 `maxInFlight` 帧可以在未确认时发出。`SHADOW_GFX_ACK_STALL_MS 2000`：从没确认过的客户端仍然每 2 秒放行一帧（兜底，防死锁）。函数体被截断，没读到判定代码。
  - `avc420_compress` 返回 2 表示码控推迟该帧，损伤区域退回表面区域，下次再发。
- xrdp（`xrdp/xrdp_egfx.c`、`xrdp/xrdp_mm.c`，摘要，没读到完整文件）：
  - `xrdp_egfx_process_frame_ack`（约 754-778 行）只解析三字段并回调 `egfx->frame_ack`，无状态；QoE 确认（约 887 行）被忽略 — [xrdp_egfx.c](https://raw.githubusercontent.com/neutrinolabs/xrdp/devel/xrdp/xrdp_egfx.c)
  - `xrdp_mm_egfx_frame_ack`：仅检查 queue_depth 是否为 SUSPEND；frame_id 越界则视为确认所有已发帧；`frame_id_client = MAX(frame_id, frame_id_client)`，乱序确认被忽略；然后 `xrdp_mm_update_module_frame_ack`：当 `frame_id_client + frames_in_flight > frame_id_server` 且有新帧时，通知模块可继续（`mod_frame_ack`）。resize 时用 `INT_MAX` 一次释放所有等待帧 — [xrdp_mm.c](https://raw.githubusercontent.com/neutrinolabs/xrdp/devel/xrdp/xrdp_mm.c)
  - 即 xrdp 规则：服务端已发帧 id - 客户端最新确认 id >= frames_in_flight 就不再放行新帧。`frames_in_flight` 的取值（XRDP_GFX_FRAMES_IN_FLIGHT）所在文件没读到，未核实。
- 同类实现的参考（只引用二手描述，未读 GPL 代码）：gnome-remote-desktop 提交说明称 GFX surface 默认允许 1 帧在途，缺 2 个以上确认时进入限流 — [提交邮件](https://lists.gnome.org/archives/commits-list/2021-September/msg00820.html)；KDE krdpserver 的 bug 报告称窗口随 RTT 自适应、下限 2 帧 — [KDE bug 520260](https://bugs.kde.org/show_bug.cgi?id=520260)。都是搜索摘要，未核实。

### Inferences
- 规范里 queueDepth 是客户端缓冲的"字节"，不是帧数，所以服务端有两个独立信号：按帧的往返（确认延迟）和按字节的客户端积压。FreeRDP shadow 只存了 queueDepth，没用它限流（只用它判断是否暂停），说明业内实际只用"在途帧数"一个信号。
- 三个实现都有"暂停确认/从未确认"的兜底（FreeRDP：暂停视为 0 在途，2 秒放行一帧；xrdp：resize 时全部释放），说明不能让确认缺失把发送端永久卡死。对应到 PeerDesk：每个等待状态要有时限（与 CLAUDE.md 的状态机原则一致）。
- timeDiffSE/timeDiffEDR 把"解码耗时"和"渲染耗时"分开上报；PeerDesk 的接收端反馈如果要区分网络、解码、显示延迟，可以借这个拆分。但 xrdp 忽略它，规范称仅供信息，不能说业内用它做控制。

### Gaps
- 规范里没找到"服务端必须限制多少未确认帧"的条文；3.2.5 下"处理收到的 FrameAcknowledge"一节没抓到（只确认了 3.2.5.12）。可能该节文字就很少，未核实。
- FreeRDP `shadow_client_gfx_must_wait()` 函数体和 `SHADOW_GFX_FRAMES_IN_FLIGHT` 默认值未读到；xrdp 的 `frames_in_flight` 默认值和位置（可能在 xrdp_encoder.c）未读到。行号均来自摘要，需要引用前核对。
- FreeRDP 的 channels/rdpgfx 服务端实现（`channels/rdpgfx/server/rdpgfx_main.c`）没读。

## 能力集（8.0、8.1、10.0-10.7）和标志位

### Takeaway
各版本能力集结构相同：version(4B)、capsDataLength(4B，=4)、flags(4B)；版本变化主要体现在可用标志和是否支持 H.264/AVC 变体。已核实 8.0、10.0、10.7；8.1、10.1-10.6 没读。

### Cited Findings
- v8.0：version=0x00080004，capsDataLength=4。THINCLIENT=0x00000001：位图缓存必须限制为 16 MB，且必须用 RemoteFX 编解码器（MS-RDPRFX）而不是 RemoteFX Progressive；SMALL_CACHE=0x00000002：缓存限制为 16 MB。两者不应同时指定；都没指定则缓存按 100 MB 计 — [2.2.3.1](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpegfx/027dd8eb-a066-42e8-ad65-2e0314c4dce5)（逐字）
- v10.0：version=0x000A0002；标志 SMALL_CACHE 0x02；AVC_DISABLED 0x20：不支持 WireToSurface1 里的任何 H.264 模式；没设时客户端 MUST 能处理 YUV444 模式的 H.264 — [2.2.3.3](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpegfx/d1899912-2b84-4e0d-9e6d-da0fd25d14bc)（逐字）
- v10.7：version=0x000A0701；标志 SMALL_CACHE 0x02、AVC_DISABLED 0x20、AVC_THINCLIENT 0x40（定义见 2.2.3.6，未读）、SCALEDMAP_DISABLE 0x80：不支持 MapSurfaceToScaledOutput（2.2.2.22）和 MapSurfaceToScaledWindow（2.2.2.23） — [2.2.3.10](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpegfx/ba94595b-04de-4fbd-8ee4-89d8ff8f5cf1)（逐字）
- 规范当前版本 19.0（2026-05-11） — [规范首页](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpegfx/da5c75f9-cd99-450c-98c4-014a496942b0)
- 搜索摘要提到 10.7 以外还有 RDPGFX_CAPSET_VERSION102/103/104/105/106，章节号 2.2.3.5-2.2.3.9（QoE 页面的列表给出）— [2.2.2.21](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpegfx/17aaf205-23fe-467f-a629-447f428fdda0)

### Inferences
- SMALL_CACHE 的目的是限制客户端内存（16 MB 对 100 MB），THINCLIENT 同时换掉 Progressive 编码，说明能力协商直接用来按客户端算力和内存降级，而不是服务端猜。

### Gaps
- v8.1（AVC420_ENABLED 在其中）、10.1-10.6 的标志位值和每个版本带来的服务端行为变化没读；AVC_THINCLIENT 的确切语义没读（2.2.3.6）。
- 缓存槽数：规范里 8.0 页面只给了字节上限（16/100 MB）；每个缓存槽数没读到（可能在 CacheImportOffer 等命令章节）。

## 表面和命令（CreateSurface、SurfaceToSurface、缓存命令等）

### Takeaway
本轮没有读到这些命令的规范章节，不能给出字段级描述。

### Cited Findings
- 规范页面已知：RDPGFX_MAP_SURFACE_TO_SCALED_OUTPUT_PDU 是 2.2.2.22，MAP_SURFACE_TO_SCALED_WINDOW_PDU 是 2.2.2.23，StartFrame 2.2.2.11，EndFrame 2.2.2.12，FrameAcknowledge 2.2.2.13，QoE 确认 2.2.2.21 — 同上述各页。
- 缓存位图上限 16 MB（SMALL_CACHE/THINCLIENT）或 100 MB（默认）— [2.2.3.1](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpegfx/027dd8eb-a066-42e8-ad65-2e0314c4dce5)

### Inferences
- 无可靠依据的推断不写。

### Gaps
- 未核实：CreateSurface、DeleteSurface、MapSurfaceToOutput/Window、SolidFill、SurfaceToSurface、SurfaceToCache、CacheToSurface、CacheImportOffer/Reply、EvictCacheEntry 的字段与用途；StartFrame 的 timestamp 字段格式；缓存节省带宽的量化数据（没找到任何来源）。

## MS-RDPBCGR 旧机制：Suppress Output、Refresh Rect

### Takeaway
Suppress Output 是客户端最小化时让服务端整体停发画面的开关；Refresh Rect 是客户端要求重绘某些矩形。这两个都是"开关"，不是按帧节奏的流控。

### Cited Findings
- Suppress Output PDU：TS_SUPPRESS_OUTPUT_PDU（2.2.11.3.1），pduType2=PDUTYPE2_SUPPRESS_OUTPUT(35)；allowDisplayUpdates 1 字节：0x00 SUPPRESS_DISPLAY_UPDATES（关）、0x01 ALLOW_DISPLAY_UPDATES（开）；desktopRect（8 字节）只在允许更新时出现。通常窗口最小化/还原时发；不结束会话。General Capability Set 的 suppressOutputSupport 标志表示服务端支持。Appendix A 提到：部分 RDP 7.1 RemoteFX 和 RDP 8.x-10.x 服务端需要连续发"关、开"两个 PDU 来强制整个桌面刷新 — [搜索摘要，含 MSDN 2.2.11.3.1](https://msdn.microsoft.com/en-us/library/cc240648)，页面本身未逐字读
- Refresh Rect PDU：2.2.11.2，客户端请求重绘一个或多个矩形；General Capability Set 里有服务端支持的标志 — [2.2.11.2](https://learn.microsoft.com/fr-fr/openspecs/windows_protocols/ms-rdpbcgr/69451fd0-9d7b-4e7d-9322-c325802d9fdd)（只有搜索摘要，矩形字段没读）

### Inferences
- "Suppress 后恢复需要整屏刷新"说明恢复路径要有"全量补发"的明确语义；PeerDesk 里对应的是接收端不可见/恢复后的关键帧/整屏刷新请求，不要依赖增量。

### Gaps
- Suppress Output 的服务端处理规则（停发后是否累积脏区）没读；TS_FRAME_ACKNOWLEDGE_PDU 的字段（frameId）及 MS-RDPBCGR 里 Frame Marker 命令的处理规则没读。

## 微软公开说明：为什么限帧率而不是画质

### Takeaway
没找到。

### Cited Findings
- （无）

### Inferences
- 无。

### Gaps
- 没有搜索 Tech Community/RDS 博客或大会演讲；没有找到任何微软原文说明"客户端或网络落后时降帧率而非画质"。需要后续专门查（建议关键词：RemoteFX adaptive graphics、RDP 8 "Adaptive graphics" blog、Windows Server 2012 RDS "frame rate"）。以上结论不能当作已验证事实。
