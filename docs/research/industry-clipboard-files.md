# 同行的"复制粘贴文件 / 大内容"做法调研

调研日期：2026-12-06。目的：给 PeerDesk "本机复制、远程粘贴（或反过来）文件，要有进度条、能取消、不挤卡画面"
提供设计依据。

**证据等级约定**：
- 【读到原文】：打开了原页面/源码并读到对应文字。
- 【仅搜索摘要】：只看到搜索结果的摘要，没能打开原页，可信度较低。
- 【未查到】：没找到，不猜。
- 【推断】：我的判断，没有出处直接说。

---

## 1. 微软 RDP：CLIPRDR（MS-RDPECLIP）

### 做法
- **复制时只发"有什么格式"，不发内容**【读到原文】。规范把这叫延迟渲染（delayed rendering）：
  "When a copy operation takes place, the actual data associated with the Clipboard Format is not copied onto the
  remote clipboard. Only the format ID ... is placed on the clipboard. The data ... is sent only if a paste
  operation is executed." 并要求系统剪贴板支持延迟渲染，"以保证剪贴板同步的效率"。
  出处：[Delayed Rendering of Clipboard Data](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpeclip/fa309d1b-8034-44bf-b927-adfc753e69c1)
- **文件列表的格式名固定为 "FileGroupDescriptorW"**【读到原文】，格式 ID 各机器不同，靠名字对上。
  出处：[Clipboard Format](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpeclip/f293d8e4-7858-4f5f-b00e-8e67323d0538)
- **粘贴时才取文件**【读到原文】：粘贴方先发 Format Data Request 取文件列表，拿到列表后"可以"
  对列表里的某个文件发 File Contents Request，对方用 File Contents Response 回数据。
  出处：[Paste Sequence](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpeclip/30688d09-96b6-46f8-af18-ea1998bb7987)
- **按需、按范围取**【读到原文】：File Contents Request 带 `streamId`（请求响应配对）、`lindex`（第几个文件）、
  `dwFlags`（`FILECONTENTS_SIZE` 取大小 / `FILECONTENTS_RANGE` 取一段）、`nPositionLow/High`（偏移）、
  `cbRequested`（最多读多少字节）、可选 `clipDataId`。失败用 `CB_RESPONSE_FAIL`。
  出处：[File Contents Request PDU](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpeclip/cbc851d3-4e68-45f4-9292-26872a9209f2)
  含义：协议里没有"整个文件推过去"的消息，只有"我要第 N 个文件从偏移 X 起的 Y 字节"。
- **Lock/Unlock Clipboard Data**【读到原文】：让持有方在粘贴进行中保留文件流，即使对方剪贴板已变，
  粘贴也能继续取（`clipDataId` 标记）。
  出处：[Lock Clipboard Data PDU](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpeclip/150bac72-bc7f-42e5-9e8e-cb5a0ddc7dbc)
- **大小上限**【读到原文】：CLIPRDR 复制文件不支持超过 2 GB，失败时无错误提示；超大文件要走驱动器重定向。
  协议后来加了 `CB_HUGE_FILE_SUPPORT_ENABLED` 能力位（偏移高 32 位才可非零）。
  出处：[KB 2258090](https://learn.microsoft.com/en-us/troubleshoot/windows-server/remote/copying-2-gb-file-by-clipboard-redirection-fails)、
  上面的 File Contents Request 页。

### 进度显示、取消
- 规范里**没有进度和取消消息**【读到原文：Paste Sequence、File Contents Request、Lock 三页均无】。
  我没通读整份规范，所以只能说"读到的这几页没有"，不敢说整份没有。
- 进度框是谁显示的：【推断】文件内容通过 OLE 数据对象的流（IStream）按需读取，粘贴方的资源管理器
  拿到的是一个"看起来像本地文件"的数据对象，复制进度框是资源管理器自己的，进度来自它读流的速度。
  这条没有微软原文，依据是 RustDesk README 写的"Windows 上文件读取走 stream 文件接口"和上述协议结构。
- 取消：【推断】用户在资源管理器的复制框里点取消，就是停止读流，协议层不需要取消消息。
  协议里只能看到"不再发 Request"，没有"取消对方正在进行的 Request"。
- 实际体验：微软论坛有用户报告"没有进度条""重复下载一倍流量"
  （[论坛帖](https://techcommunity.microsoft.com/discussions/azurevirtualdesktopforum/microsoft-remote-desktop-urdc-copypaste-file-transfer-issues/2217498)，
  只读到搜索摘要，【仅搜索摘要】）。

### 通道与优先级
- 静态虚拟通道在**主 RDP 连接里**传，数据会被切块，每个通道是独立数据流，最多 31 个静态通道
  【读到原文】[Static Virtual Channels](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpbcgr/343e4888-4c48-4054-b0e3-4e0762d1993c)。
- 通道定义里有优先级位：`CHANNEL_OPTION_PRI_HIGH/MED/LOW`，"Channel data MUST be sent with high/medium/low
  MCS priority"【读到原文】[CHANNEL_DEF](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpbcgr/a9b9dc4a-6ae4-4b04-a6f5-87e5ed6fd7e7)。
  也就是说"优先级"是协议提供的，由虚拟通道自己声明。
- **CLIPRDR 默认用哪个优先级、图形是否让路、实际带宽怎么分**：【未查到】。规范只给了标志位，
  没读到调度策略。Citrix ICA 文档写了"Medium 给批量任务（如客户端驱动器映射），High 给屏幕/键鼠"，
  【仅搜索摘要】，且是 Citrix 不是 RDP：[Citrix 文档](https://support.citrix.com/s/article/CTX128190-how-to-change-virtual-channel-priorities)。

---

## 2. RustDesk（读源码，master 分支，2026-12 拉取）

### 做法
- **直接沿用 CLIPRDR 的设计**【读到原文】：`libs/clipboard/README.md` 写明核心逻辑来自 FreeRDP，
  流程是"本机监听剪贴板 → 复制时通知对端 → 对端请求文件列表 → 对端应用读文件时发按偏移+大小的请求 →
  本机回内容"，"文件一个一个粘贴"。
  出处：[libs/clipboard/README.md](https://github.com/rustdesk/rustdesk/blob/master/libs/clipboard/README.md)
- **Windows**：隐藏窗口订阅 OLE 剪贴板，读文件走流接口（同 README）。
  **Linux/macOS**：需要编译特性 `unix-file-copy-paste`；用 FUSE 挂载一个虚拟目录，
  应用读文件时 FUSE 把 POSIX read 翻译成 File Contents Request，目录树由对端文件列表生成（同 README）。
  FUSE 里等待对端回复有超时（`recv_timeout(self.timeout)`，
  [fuse/cs.rs](https://github.com/rustdesk/rustdesk/blob/master/libs/clipboard/src/platform/unix/fuse/cs.rs)）。
- **单次范围读上限 16 MiB**，更大的读取会被拒绝而不是截短（"短响应在 Windows 上会被 IStream 调用方当成文件结尾"），
  还会预读下一个文件
  （[serv_files.rs](https://github.com/rustdesk/rustdesk/blob/master/libs/clipboard/src/platform/unix/serv_files.rs) 开头注释）。

### 走哪条通道
- **和画面同一条连接**【读到原文】：剪贴板文件消息是主连接里的 `Message::Cliprdr`，
  被控端在 `connection.rs` 里用 `self.stream.send(&clip_2_msg(clip))` 发出，
  与视频、输入共用 `self.stream`。同文件的注释原话：
  "Maybe we should end the connection, because copy&paste files causes everything to wait."
  （[src/server/connection.rs](https://github.com/rustdesk/rustdesk/blob/master/src/server/connection.rs) 约第 6491 行）。
  这是开发者自己承认：粘贴文件会让整条连接上的东西都在等。
- 另外 RustDesk 有独立的"文件传输"功能（文件管理器窗口），那是单独一类连接，不是复制粘贴；这点我没有读源码细查，
  【推断】依据是它有单独的连接类型和界面。

### 进度、取消
- `src/clipboard_file.rs` 里的 `ClipboardFile` 消息类型**没有进度、取消消息**【读到原文】；
  失败只记日志并回失败响应。进度框同样靠 Windows 资源管理器自己的复制框；Linux/macOS 靠文件管理器读 FUSE 文件。
  【推断】Linux/macOS 的"进度"是文件管理器根据读取速度自己画的，我们没看到 RustDesk 自己画进度的代码。
- 何时传：粘贴时才传（读文件时才发 Request）。复制时只发文件列表（含文件名和大小），
  并有"文件审计"记录（`post_file_audit`）。

---

## 3. 其他产品

### AnyDesk
- 官方帮助页搜索摘要称：提供"复制粘贴的同步剪贴板"来传文件；设置里可只关掉"经剪贴板传文件"
  （[support.anydesk.com 文件传输页](https://support.anydesk.com/File_Manager_and_File_Transfer)）。
  【仅搜索摘要】：打开原页 404。摘要里还有一句"文件管理器不支持复制粘贴/拖放"，可能是旧文案，不能当结论。
- 进度、何时传、通道、大小上限：【未查到】。

### TeamViewer
- 剪贴板同步页写的是"文本或图像"，**没提文件**，也**没写大小上限**【读到原文】
  [clipboard sync KB](https://www.teamviewer.com/en/global/support/knowledge-base/teamviewer-remote/remote-control/control-clipboard-sync-during-remote-support-sessions/)。
  自动同步关掉时只能手动发"最后复制的一项"（一次性发送）。
- 文件：FAQ 写"会话中可用拖放或复制粘贴发文件"；完成时弹通知；文件传输界面可排队和管理；
  "不设严格文件大小上限"；Mac 拖放需对方点允许，30 秒无响应自动拒绝【读到原文】
  [File sharing](https://www.teamviewer.com/en-us/solutions/use-cases/file-transfer/)。
  页面没有描述进度条。通道、复制时传还是粘贴时传：【未查到】。

### Chrome Remote Desktop
- 官方帮助页（[answer/1649523](https://support.google.com/chrome/answer/1649523)）**没有**文件传输和剪贴板的内容。
- 第三方文章称有侧边栏"上传/下载文件"，单向体验不一；官方说明和大小上限【未查到】。
  不引用这些第三方文章当依据。

### Parsec
- 官方帮助页只看到"复制粘贴"开关，描述是"在客户端和主机间复制粘贴**文本**"
  （[Advanced Configuration Options](https://support.parsec.app/hc/en-us/articles/32381443626516-All-Advanced-Configuration-Options)）
  【仅搜索摘要】。Feature Matrix 页打开 403。
- 是否支持复制文件、进度、上限：【未查到】。不要据此断言它"不支持"。

### Splashtop
- 官方功能页：复制文件到剪贴板，到另一台电脑的目标文件夹粘贴，**复制粘贴只支持 Windows**；
  Windows 与 Mac 之间用拖放；也有文件管理器窗口
  【读到原文】[file-transfer 功能页](https://www.splashtop.com/en-ie/features/file-transfer)。
  页面没提进度和大小上限。
- 另一支持页搜索摘要称最大 64 GB（v3.2.6.0）【仅搜索摘要】，来源是
  [Splashtop 帮助中心](https://support-splashtopbusiness.splashtop.com/hc/articles/212725323)（打开 403）。

### ToDesk
- 帮助中心：工具栏"控制 → 共享剪切板"打开后，主被控端文本可复制粘贴
  （[solo-297](https://www.todesk.com/helpcenter/solo-297.html)）【读到原文】。
- 官网功能列表：文件传输"支持拖拽与复制粘贴，专享高速服务器"（同页，【读到原文】）。
  含义：复制粘贴文件走的是**独立的文件传输服务器**，不是剪贴板通道。【推断】这是最接近 PeerDesk 想法的同行做法，
  但没写"粘贴时才建连接"，也没写进度。

### 其他云桌面（对"大内容"上限有参考价值，【仅搜索摘要】）
- 阿里云无影：剪贴板适合小文件和文本，超过 100 MB 建议改用本地磁盘映射
  （[文档](https://help.aliyun.com/zh/edsp/user-guide/transfer-files)）。
- 微软 RDP 的 2 GB 上限见第 1 节（读到原文）。

---

## 4. 复制时传，还是粘贴时传？
- **粘贴时传，是 RDP 规范的明确原则**【读到原文】：复制只放格式 ID/文件列表，"data is sent only if a paste
  operation is executed"。复制了没粘贴，**不会传文件内容**，只传了文件列表（名字、大小、属性）。
- RustDesk 沿用同一做法【读到原文】，复制后没粘贴也不传内容。
- TeamViewer 的"自动同步关闭时，只能手动发最后一项"、"文件需对方点允许"是另一种思路（对方确认后才传），
  但没读到它复制时是否先传。
- AnyDesk、Splashtop、ToDesk：【未查到】复制时传还是粘贴时传。
- 剪贴板内容（文本、小图）一般复制时就同步，只有文件走延迟渲染：RDP 规范说的是所有格式都可延迟，
  但 TeamViewer 文本/图片是自动同步【读到原文】。

## 5. 传输期间画面卡不卡
- RustDesk：**源码注释自己承认会卡**（"causes everything to wait"），因为和画面共用一条连接【读到原文】。
- RDP：协议提供通道优先级位（见第 1 节），**没读到**微软写"剪贴板限速给画面让路"的文档；
  网上"复制大文件卡死会话"的帖子很多（如 [Microsoft Q&A](https://learn.microsoft.com/en-us/answers/a/331596)，
  【仅搜索摘要】），但根因没有官方说法。
- 其他产品：没有找到文档或评测提到"剪贴板传输时限速、给画面让路"。ToDesk 用独立服务器传文件
  【读到原文】，间接说明它们没有把文件塞进画面通道，但原因没写。【未查到】直接证据。

---

## 对 PeerDesk 的启示

1. **粘贴时才传内容，复制时只发文件列表（名字、大小、数量）。** 有出处支撑：RDP 规范的延迟渲染原则、RustDesk 同做法。
   复制大文件没粘贴，不会白传，只多发一份很小的列表。
   细节要注意：复制时不能同步读文件内容、不能算哈希，否则会拖慢复制。（推断）
2. **按"请求某文件、某偏移、某长度"的拉取模型取数据，而不是推整个文件。** 有出处支撑：File Contents Request
   的 `lindex/偏移/cbRequested`，RustDesk 单次上限 16 MiB 且超限拒绝而不是截短。
   好处：文件管理器边读边显示、用户取消就是不再发请求，不需要在传输层补一套取消协议。
   注意：支持大于 2 GB 要用 64 位偏移（微软的 2 GB 坑，有出处）。
3. **文件内容不要和画面共用一条流。** 有出处支撑（反面）：RustDesk 共用主连接，开发者注释承认会让"一切都在等"；
   RDP 即使有优先级位，调度策略我们没查到。ToDesk 走独立文件服务器（读到原文），方向一致。
   我们已有"文件管理单独 P2P 连接"的设计，复制粘贴应复用它，而不是塞进画面连接。
4. **建连接放在"用户按粘贴"那一刻，建一次后复用——同行没有现成先例，是我们自己的设计。** 推断。
   没有同行公开资料写"粘贴时才建传输连接"。风险：第一次粘贴要等打洞（几百毫秒到数秒，不开中继时更久），
   所以要有"正在连接"的状态，打洞失败要明确告诉用户原因和办法，不能静默降级到画面通道。
   折中选项：复制时（只发列表那一刻）顺手预热连接，粘贴时多半已通。这个会让没粘贴的复制也建连接，成本需要权衡。
5. **进度和取消要自己做，不要指望对端系统帮忙。** 部分有出处：RDP 和 RustDesk 都没有进度/取消消息
   （读到的页面和源码里没有），它们靠 Windows 资源管理器自己的复制框；Linux/macOS 靠文件管理器读虚拟文件。
   PeerDesk 想要统一的进度条和取消，就得在我们自己的文件传输连接上做（已传字节、速度、取消）。（推断）
   两种实现可选：Windows 用 OLE 延迟渲染数据对象 + 流，由系统的复制框显示进度（同行做法，但进度体验不统一）；
   或者粘贴时由我们自己在本机落盘并显示自己的进度条（多一步，体验统一）。需要产品负责人选。
6. **大小和超时要有明确的限制和失败原因。** 有出处支撑：RDP 超过 2 GB 静默失败（"你没有收到错误消息"）是反例，
   RustDesk FUSE 读取有超时。PeerDesk 按"诚实"原则，要给出失败原因（对方断线、超时、磁盘满、权限）和办法。
   文本和图片等小内容（TeamViewer 式自动同步）和文件分开处理，大文本设上限并提示。（推断）

**缺口（需要实机或另外查）**：Parsec、AnyDesk、Chrome Remote Desktop 的官方说明没读到；RDP 通道优先级的实际调度行为
没查到；Windows 资源管理器进度框的归属只有推断。需要时可以在一台 Windows 实机上抓 RDP 粘贴大文件的包，
或读 FreeRDP 的 `cliprdr` 源码确认进度和取消的行为。
