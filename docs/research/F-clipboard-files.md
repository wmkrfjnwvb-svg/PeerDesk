# F：远程剪贴板虚拟文件（粘贴时按需拉数据）调研

日期：2026-12-06。给 PeerDesk 下一步实现用。不改仓库、不编译，纯调研。

**读法和可信度标记**（按 CLAUDE.md "不造假、诚实"）：
- 【已读原文】：我打开了出处页面，内容和页面一致。
- 【社区/二手】：论坛、PR 描述、博客，不是官方文档，可能过时。
- 【推测】：根据已读材料推出来的，没有原文直接说。
- 【待实测】：必须在真机上量过才能下结论，文末给出实测清单。
- 许可证：没有打开任何 RustDesk 的页面和源码。FreeRDP 是 Apache-2.0，可借鉴，借鉴要进 `THIRD_PARTY_NOTICES.md`。
  注意：FreeRDP 的源码是用网页摘要工具读的（摘要，不是逐行原文）。真正照着实现之前，要在 GitHub 上把对应文件再逐行读一遍。

---

## 1. 结论

| 平台 | 方向 | 能不能做 | 推荐做法 |
|---|---|---|---|
| Windows 被控端（资源管理器粘贴） | 控制端复制 → 被控端粘贴 | **能做**，业界标准做法，Explorer 原生支持边读边写、自带进度 | `IDataObject` 提供 `FileGroupDescriptorW` + 每个文件一个 `FileContents`（`IStream`，按 `lindex` 区分）；专用 STA 线程 + 消息循环 + `OleSetClipboard`；实现 `IDataObjectAsyncCapability`；`Preferred DropEffect = COPY` |
| macOS 被控端（Finder 粘贴）/ macOS 控制端接收被控端的文件 | 两个方向都要 | **文件承诺（`NSFilePromiseProvider`）放通用剪贴板：不能做**（Finder 的粘贴不兑现；见第 5 节）。**能做的是 FreeRDP 的办法**：真实占位文件 + `NSFilePresenter`/`NSFileCoordinator`，读的时候下载 | 占位文件 URL 放通用剪贴板，Finder 读取时通过 `relinquishPresentedItemToReader:` 回调边等边下。**关键点要实测**（第 5.4 节） |
| Linux | 两个方向 | 能做，FUSE 方案，以后做 | FreeRDP / xrdp 都是 FUSE 挂载 + `text/uri-list`；见第 6 节 |

**对 PeerDesk 的整体建议**
1. 保持现有“20 MB 以内直接推送、解到临时目录、放 `CF_HDROP`”不变。它兼容所有程序（包括只认 `CF_HDROP` 的程序），已经证明没问题，不动。
2. 超过 20 MB（或以后想统一）的文件，**只加虚拟文件路径**：复制时只推送文件清单（名字、相对路径、大小、修改时间），粘贴时才按偏移向控制端读。读文件用现有文件传输连接和“按偏移读”协议，不新造协议。
3. 不能同时放 `CF_HDROP` 和虚拟文件做同一批文件：`CF_HDROP` 要求文件已经存在于磁盘，而我们是惰性的。【推测】Explorer 会优先选 `CF_HDROP`（微软文档：“按质量顺序枚举，目标取第一个能处理的”，`CF_HDROP` 是现有文件的推荐格式）。所以按大小分流：小文件走 `CF_HDROP`，大文件走虚拟文件，不混放。
4. Windows 做法是标准的，风险主要在 **STA 线程上 `IStream::Read` 阻塞、取消、断网语义**（第 2 节），不在格式本身。FreeRDP 的 Windows 客户端在这几处都有明显缺口（第 2.9 节），我们要做得更好。
5. macOS 先做 FreeRDP 式占位文件，**但在写任何生产代码前先做一个最小实测程序**（第 5.4 节），因为核心前提“Finder 读占位文件时会走文件协调”是 FreeRDP 作者在注释里的说法，我没有独立验证。

**对标差距**（要写进路线图）：
- RDP（mstsc）和 FreeRDP：粘贴时按需拉，Windows 上标准；AnyDesk：文档写的是传输完成后弹出 Finder 窗口显示文件（偏向“先传完再给”，不是边粘贴边拉）【社区/二手，见出处 31】。
- 我们现在 20 MB 以上要走单独的文件传输；做完本项后，大文件也能直接 Ctrl+V，体验追平 mstsc 一档。

---

## 2. Windows 实现要点

### 2.1 数据对象和格式【已读原文，除注明外】

微软 Shell 剪贴板格式文档（出处 1）：
- `CFSTR_FILEDESCRIPTOR` 和 `CFSTR_FILECONTENTS` 是一对。前者的 `STGMEDIUM` 是 `TYMED_HGLOBAL`，指向 `FILEGROUPDESCRIPTOR`（`cItems` 加上 N 个 `FILEDESCRIPTOR`）。后者每个文件一个，目标调 `GetData` 时把 `FORMATETC.lindex` 设成该文件在描述符数组里的**从零开始的序号**。
- 文件内容“通常用 `IStream` 表示，这样不用把文件放进内存”，此时 `tymed = TYMED_ISTREAM`（也可以是 `TYMED_ISTORAGE` 或 `TYMED_HGLOBAL`）。
- 格式名是要注册的，除了 `CF_HDROP` 都不是预定义值：要对每个名字调 `RegisterClipboardFormat`。名字：`FileGroupDescriptorW`、`FileContents`、`Preferred DropEffect`、`Performed DropEffect`、`Paste Succeeded`【名字字符串是我凭记忆写的常量，实现时要对着 `shlobj_core.h` 核一遍；`windows` crate 里这些 `CFSTR_*` 常量可能缺，arboard 的 Windows 后端注释里也提到有缺（出处 20）】。

`FILEDESCRIPTORW`（出处 2）：
- 字段：`dwFlags, clsid, sizel, pointl, dwFileAttributes, ftCreationTime, ftLastAccessTime, ftLastWriteTime, nFileSizeHigh, nFileSizeLow, cFileName[MAX_PATH]`。
- `dwFlags` 里的有效位：`FD_ATTRIBUTES(0x4)`、`FD_CREATETIME(0x8)`、`FD_ACCESSTIME(0x10)`、`FD_WRITESTIME(0x20)`、`FD_FILESIZE(0x40)`、`FD_PROGRESSUI(0x4000)`、`FD_UNICODE(0x80000000，Vista 起)`。
- “要创建零长度文件：设 `FD_FILESIZE`，大小高低位都为 0”，内容用 `TYMED_ISTREAM` 或 `TYMED_HGLOBAL`。
- 大小：`nFileSizeHigh:nFileSizeLow` 是 64 位，所以超过 4 GB 在描述符上没有问题（见 2.6）。
- 一个结构大小：4+16+8+8+4+24+4+4+520 = **592 字节**（我算的，字段表来自出处 2）。`FILEGROUPDESCRIPTORW` = 4 字节 `cItems` + 592×N。可以做成纯逻辑单元测试的断言。
- 进度条：Raymond Chen（出处 5）说不给大小，进度条不知道总量；示例里设了 `FD_FILESIZE | FD_WRITESTIME`。所以**一定设 `FD_FILESIZE`**，设 `FD_PROGRESSUI` 让 Explorer 显示自己的进度（FreeRDP 也设了 `FD_ATTRIBUTES | FD_FILESIZE | FD_WRITESTIME | FD_PROGRESSUI`，出处 9）。

`IDataObject` 要实现的方法（出处 4，Shell Data Object）：
- `EnumFormatEtc`：按质量顺序列出格式；`FileContents` 只需要列**一条**（文档原话：不需要列多条，数量从 descriptor 里取）。
- `GetData`：对 `FileContents` 必须看 `lindex`，不能只看 `cfFormat` 和 `tymed`。`tymed` 可能是几个位的并集，由数据对象选一个，我们只选 `TYMED_ISTREAM`。
- `SetData`：目标会把 `Performed DropEffect`、`Paste Succeeded` 等写回数据对象，所以要能接收（至少不报错）。
- `QueryGetData`、`GetDataHere`（可 `E_NOTIMPL`）、`DAdvise`（返回 `OLE_E_ADVISENOTSUPPORTED`，FreeRDP 就这样，出处 9）。
- 同一格式不同 `lindex` 多份的情形：**每次 `GetData` 都新建一个 `IStream`**。FreeRDP 为此踩过：代码注释说“每个请求都用新文件清单回应，上一份清单的流不能复用”，并且 2026-12-03 还有提交“对每份收到的文件清单重建 IStream 数组”（出处 11，只看到提交标题）。

### 2.2 线程模型：STA、消息循环、`OleSetClipboard`

已读原文：
- `OleInitialize` 把当前线程设成 STA，剪贴板、拖放、OLE 都要求先调它；“OLE 操作不是线程安全的”；如果线程之前是 MTA，会返回 `RPC_E_CHANGED_MODE`（出处 14）。
- `OleSetClipboard`：把数据对象指针放进剪贴板，**对它 `AddRef`**；所有格式都是**延迟渲染**，剪贴板里只有指针；剪贴板所有权给 OLE 内部的一个窗口，该窗口用 `WM_RENDERFORMAT` 转给我们的 `IDataObject`；别的程序正占着剪贴板时会失败（`CLIPBRD_E_CANT_OPEN`）（出处 6）。
- STA 必须有消息循环，否则别的进程/别的线程的调用进不来：COM 给每个 STA 建一个隐藏窗口 `OleMainThreadWndClass`，调用是作为窗口消息送来的；同一时间只处理一个调用，调用是排队的；对象的方法里如果又取消息，会发生重入（出处 16）。
- `OleGetClipboard`（出处 17）：源程序还活着时，返回的数据对象“可能把调用转发给原始数据对象，因此可能发起 RPC”；“只应短暂持有这个对象，它会消耗提供者程序的资源”；剪贴板内容是不可信数据。

**由此推出的设计**（【推测】，要实测）：
- 用**一条专用线程**：`OleInitialize` → 创建数据对象 → `OleSetClipboard` → `GetMessage` 循环（可以用 `MsgWaitForMultipleObjects` 同时等我们自己的命令事件）。这条线程只做 COM 的事，不做网络和磁盘。FreeRDP 也是这样的结构：专用线程 `OleInitialize(0)`，消息窗口加 `GetMessage` 循环，`OleSetClipboard` 通过 `PostMessage` 到这条线程执行（出处 9）。
- Explorer 在另一个进程里，它拿到的是代理；它调 `GetData`/`IStream::Read` 的时候，**这些调用都排在我们这条 STA 线程的消息队列里按顺序执行**。如果 `Read` 里阻塞等网络，这条线程上的其它调用（`QueryGetData`、`SetData`、另一个文件的 `Read`、取消通知）全被堵住。
  - 方案 A（简单，FreeRDP 就是这样）：`Read` 在 STA 线程里阻塞等事件，另一线程（网络）完成后置事件。代价：粘贴期间这条线程没法处理任何别的调用；等待必须有超时。
  - 方案 B：`Read` 里等待时用 `CoWaitForMultipleHandles` 边等边泵消息（微软 STA 文档警告：在 STA 里用普通等待原语阻塞会使跨公寓调用卡死，应当用 `CoWaitForMultipleHandles`，出处 16 页首的警告框）。代价：可重入，要保证 `Read` 不被同一流的其它调用打乱。
  - 方案 C：让流对象不属于 STA（放在 MTA 里，自己实现 `IMarshal` 或聚合自由线程封送器），这样 Explorer 的 `Read` 不排队到 STA。**我没有找到权威资料说明剪贴板路径下这样做对不对**，列为【待实测】。先用 A 或 B。
- 微软文档没有规定“`OleSetClipboard` 线程退出会怎样”。从“剪贴板所有权给 OLE 内部窗口、该窗口在调用线程上”可推测：**该线程退出，剪贴板内容就失效**（【推测】）。所以这条线程要活到我们不再提供这份数据为止。

### 2.3 进程退出：`OleFlushClipboard` 要不要？

已读原文（出处 7、6）：
- `OleFlushClipboard` 把数据“渲染”到系统剪贴板并释放数据对象指针，使得**程序退出后还能粘贴**。它只留下“以全局内存（HGLOBAL）提供的格式”，`TYMED_FILE` 除外；例子里是把存储对象复制进内存。
- 没有 flush，程序退出后别的程序再来取数据，数据对象已经没了。`OleSetClipboard(NULL)` 是清空剪贴板；文档建议：不需要在退出后留数据，就在关闭时调它。
- 我们的内容是 `IStream`、可能几个 GB，flush 会把整个内容拷进内存（文档原话针对 `IStorage` 举例，`IStream` 很可能同理，**【推测】**）——绝不能 flush。

**建议**：
- 退出（或会话断开）时：`OleIsCurrentClipboard(我们的对象)` 为真则 `OleSetClipboard(NULL)`，让剪贴板变空，而不是留一个失效指针。
- 断开后用户在被控端粘贴会怎样？按“诚实”原则，粘贴不应静默失败：清空剪贴板，同时托盘或工具条提示“远程剪贴板已因连接断开而清除”。
- 如果想让断开之后仍可粘贴，只有一种办法：这批文件已全部落地到临时目录，再换成 `CF_HDROP`（即现有小文件方案）。这等于“后台预取完成后升级为真实文件”，可作为以后的优化，不进第一版。

### 2.4 异步：`IDataObjectAsyncCapability`（旧名 `IAsyncOperation`）

已读原文（出处 3、12）：
- 可选接口，由数据对象实现，让目标（Explorer）**在后台线程**提取数据，主线程不被阻塞。接口方法：`SetAsyncMode`、`GetAsyncMode`（目标问：是否支持异步）、`StartOperation`（目标：异步提取开始）、`InOperation`（源问：目标是否在异步提取）、`EndOperation`（目标：异步提取结束）。Windows 8 起文档标注，旧名 `IAsyncOperation` 接口相同。
- 目标的步骤：`QueryInterface` 取接口 → `GetAsyncMode` 返回 `VARIANT_TRUE` → **新建线程并调 `StartOperation`** → 让 `Drop` 返回 → 后台线程提取 → 做完调 `EndOperation`。
- 文档写的场景是拖放；接口页的 Remarks 写“主要用于拖放和剪贴板操作”（出处 3）。**Explorer 粘贴时是否真的走异步路径、是不是在后台线程调我们的 `Read`，文档没明确，【待实测】**。
- 作用：Explorer 窗口不卡死、能显示自己的进度、能取消。不实现的话，Explorer 在粘贴期间主线程直接调 `Read`，网络慢时 Explorer 变“未响应”（【推测】）。
- 实现要点：`GetAsyncMode` 返回 `VARIANT_TRUE`；`StartOperation`/`EndOperation` 记录状态；`InOperation` 返回当前是否在途。`EndOperation` 的参数（HRESULT、绑定上下文、效果）我是凭记忆写的，要对着 `shldisp.h` 核。`EndOperation` 到来是**粘贴结束（成功或取消）的明确信号**，用来释放这次粘贴占用的资源（读取窗口、预取缓冲、对端文件句柄）。
- 注意：异步时调我们的 STA 的是 Explorer 的后台线程经 COM 封送过来的，仍然按 2.2 排队。

### 2.5 文件夹层级【已读原文，除注明外】

- 微软文档没有专门讲“用相对路径表示文件夹”。**事实做法**：`cFileName` 放相对路径，分隔符用反斜杠，目录条目带 `FD_ATTRIBUTES` 和 `FILE_ATTRIBUTE_DIRECTORY`。FreeRDP 就是这样（出处 9：`cFileName` 相对源目录、`FD_ATTRIBUTES`、递归遍历目录加条目、目录条目不请求大小）；virtual-file-transfer 也支持 `reports/2026/report.txt` 这样的相对路径，Explorer 会建出嵌套目录（出处 21，MIT）。
- 目录条目：先于子项出现（FreeRDP 先加目录再递归），没有内容流。**Explorer 会不会对目录条目请求 `FileContents`、请求时该返回什么，我没找到原文，【待实测】**；先对目录条目的 `GetData(FileContents)` 返回 `E_FAIL`/`DV_E_LINDEX` 并记日志，看 Explorer 是否会请求。
- `cFileName` 是 `MAX_PATH`（260 个 UTF-16 单元）：深层路径放不下。xrdp 的限制就是 260 单元、64K 条目（出处 24）。**放不下的要明确报错并告诉用户**（“路径过长，请改用文件传输”），不能静默截断。
- 控制端发来的文件清单是**不可信输入**：拒绝绝对路径、盘符、`..`、保留设备名（CON、NUL…）、末尾点和空格、非法字符；重复路径、冲突路径（文件和目录同名）拒绝。virtual-file-transfer 的校验清单就是这些（出处 21）。FreeRDP 也因为文件清单解析出过安全和健壮性问题（出处 10：解析含 `.` 的名字死循环 #13614、路径百分号编码 #13130）。这部分是纯逻辑，必须 99% 覆盖，加模糊测试。
- 现有 `pack_files` 的路径检查可以复用。

### 2.6 大文件（超过 4 GB）、时间戳

- 大小：`FD_FILESIZE` 加 `nFileSizeHigh/Low`。`IStream::Stat` 的 `STATSTG.cbSize` 是 64 位（`ULARGE_INTEGER`），`Seek` 用 64 位偏移，`Read` 的 `cb` 是 32 位（一次最多读 4 GB-1，实际总是小得多）。
- 实测先例：virtual-file-transfer 用 Explorer 传过 4 GiB + 1 字节的生成文件，内容校验通过，内存有界（出处 21；README 自述，社区/二手）。
- 我们的文件传输协议“按偏移读”是 64 位的，直接对应 MS-RDPECLIP 的 `nPositionLow/High`（出处 12：不用 `CB_HUGE_FILE_SUPPORT_ENABLED` 就应小于 2 GiB，FreeRDP 客户端宣告了这个能力位，出处 13）。
- 时间戳：`FD_WRITESTIME`，`FILETIME` 是 1601-01-01 起的 100 纳秒数；Unix 秒转换：`(秒 + 11644473600) * 10_000_000`。创建时间和访问时间用 `FD_CREATETIME/FD_ACCESSTIME`，我们协议里没有就不设。时间戳转换是纯逻辑，要有单元测试（含 1970 前、2038 后、溢出）。
- 文件在复制之后又变了（大小变化）：描述符里的大小是复制时的快照。读到的字节数和声明不一致时，`Read` 要返回错误，不能让 Explorer 得到截断但“成功”的文件（FreeRDP 也有“长度不一致就当出错”的检查，出处 9；FreeRDP 本身 2026 年还补了几处大小和范围检查，出处 11）。

### 2.7 Preferred DropEffect【已读原文】

- `Preferred DropEffect`：源程序用来告诉目标“首选移动、复制还是链接”，格式是 `HGLOBAL` 里的一个 `DWORD`（出处 1）。剪切时放 `DROPEFFECT_MOVE`，复制时放 `DROPEFFECT_COPY`；没有这个格式时，Shell 按上下文选默认动作（出处 1）。
- 我们永远是复制：加这个格式，值 `DROPEFFECT_COPY (1)`。理由：避免 Explorer 误当移动，粘贴完去删“源文件”（我们没有源文件）。
- 目标会通过 `SetData` 回写 `Performed DropEffect`、`Paste Succeeded`（出处 1、4）。我们的 `SetData` 要接收它们，仅用于日志和释放资源，**不依赖**它们到来（复制场景里不一定发）。
- 不支持剪切：控制端“剪切”文件的场景，先当复制处理，并在界面写明（远程“移动”需要对端删除原文件，需要单独设计，不进第一版）。

### 2.8 用户取消、网络断开：`IStream::Read` 返回什么

微软文档（出处 8）只说明：
- 读到的字节数少于请求时 `S_FALSE` 表示到达流末尾；`S_OK` 是读满；文档还写调用方“应该同时处理 `S_OK` 和错误作为流末尾的返回”（即调用方不能假设行为一致）；错误码列表里没有“取消”。
- `E_PENDING` 仅用于异步存储，不用于我们。

文档**没有规定**取消或断网时该返回什么，也没写 Explorer 看到错误后怎么展示、是否删除半个文件。能找到的先例：
- virtual-file-transfer 在源读取失败时返回 `STG_E_READFAULT`，取消没有指定 HRESULT；取消是协作式的，阻塞读不会被中断（出处 21，社区/二手）。
- FreeRDP 的做法是反面教材（出处 9）：`WaitForSingleObject(..., INFINITE)`，**没有超时**；服务器回复 `CB_RESPONSE_FAIL` 时，回调返回 `E_FAIL` 但**没有唤醒等待者**，等待者永远卡住；`malloc` 失败路径同样没有唤醒；没有取消机制。

**建议的语义**（【推测】，标【待实测】的部分要量）：
| 情形 | 我们做什么 |
|---|---|
| 用户在 Explorer 里点取消 | Explorer 停止调用 `Read` 并释放流，随后 `EndOperation`。我们**不是靠返回值得知**，而是靠“流被释放且没读完”和 `EndOperation` 的 HRESULT。立刻取消对端的后续读和预取，目标：取消后 1 秒内对端不再发数据 |
| 对端明确失败（文件被删、没权限、读错） | `Read` 返回 `STG_E_READFAULT`（先例）。**要实测** Explorer 的提示和半个文件是否被删除；对比 `HRESULT_FROM_WIN32(ERROR_OPERATION_ABORTED)`、`ERROR_CANCELLED` 的表现。我们还要把失败原因另行提示给用户（工具条），因为 Explorer 的错误框不会告诉用户“控制端的文件已被修改” |
| 网络断开 / 超时 | 每次 `Read` 有总期限（含重传和重连）；到期返回错误，并向用户提示“连接中断，粘贴失败”。绝不无限等。期限值待量，应该以“有进度就续期”为准（按字节进展，不按整次读时间），门槛进 e2e |
| 读超出末尾 | 返回已读字节数，`S_FALSE`（文档规定） |
| 文件在复制后发生变化（大小不一致） | 返回错误，不返回截断的成功结果（见 2.6） |

另外的要求：`Read` 返回前必须保证 `*pcbRead` 被写（有些调用方不检查返回值只看这个数）。

Explorer 如何读流（读多大块、会不会调 `Stat`、`Seek`、`CopyTo`、`Clone`）文档没写：
- 一条 Mozilla bug 评论说“Shell 只调 `IStream::Read`，不调别的方法”（出处 18，评论级别，社区/二手，且是旧版 Windows）。
- virtual-file-transfer README：“Explorer 会调 `IStream::Stat` 并要求大小”，`Seek` 仅在可 seek 时有效，`Clone` 未实现（出处 21）。
- 所以 `Stat` 必须实现（返回 64 位大小）；`Seek` 实现（支持从头 `SEEK_SET` 与 `SEEK_CUR`/`SEEK_END`，我们知道大小）；`CopyTo` 用 `Read` 循环实现（实现成本很低，Explorer 若调用就不会失败）；`Clone` 返回 `E_NOTIMPL`，**看日志**确定是否需要。这些都放进“Explorer 调了哪些方法”的真机日志里，**写成【待实测】**。

**性能**（这是我们和 FreeRDP 拉开差距的地方）：Explorer 每次 `Read` 的块大小未知【待实测】；如果每次 `Read` 都去对端走一个往返，100 ms 往返、64 KB 块就只有约 640 KB/s。需要：按顺序读取的识别 + 预取窗口（例如连续读时提前请求后面 N MB 并发请求），读缓存按偏移管理，随着 Explorer 读走而释放；这是一个纯逻辑模块（第 3 节 `ReadAhead`）。FreeRDP 的 macOS 路径单次取 1 MiB（出处 22），FUSE 路径限制单次读 8 MiB（出处 23），可作参考，但它们的 Windows 路径是每次 `Read` 一个同步往返（出处 9）。

### 2.9 FreeRDP Windows 实现：结构和教训（Apache-2.0，出处 9、10、11）

结构（`client/Windows/wf_cliprdr.c`，用摘要工具读的，不是逐行原文）：
- 线程：专用剪贴板线程：`OleInitialize(0)`，建 `HWND_MESSAGE` 消息窗口，`GetMessage` 循环，退出时 `OleUninitialize`。RDP 通道回调在另一线程，通过 `PostMessage(WM_CLIPRDR_MESSAGE, OLE_SETCLIPBOARD)` 把 `OleSetClipboard` 交给窗口线程。窗口过程处理 `WM_CLIPBOARDUPDATE`、`WM_RENDERFORMAT` 等；有老系统的剪贴板查看链备份路径。
- 数据对象：手写 vtable 的 `IDataObject`，格式表只有两项：`FileGroupDescriptorW`(HGLOBAL) 和 `FileContents`(ISTREAM)。其余方法 `E_NOTIMPL`；`DAdvise` 返回 `OLE_E_ADVISENOTSUPPORTED`。
- 取描述符：`GetData(FileGroupDescriptorW)` 发 format data 请求并等回复，按 `cItems` 为每个文件建一个 `CliprdrStream`。
- 流：`CliprdrStream_New` 只在没有 `FD_FILESIZE` 且不是目录时才发“取大小”请求；`Read` 发 `FILECONTENTS_RANGE`，偏移 `m_lOffset`，长度 `cb`，复制结果，偏移前进，短读返回 `S_FALSE`，回复比请求大返回 `E_FAIL`。
- 服务端（被复制方）：用 `OleGetClipboard` 读 `CF_HDROP` 构造描述符，递归目录，`SetFilePointer`+`ReadFile` 回应范围请求，缓存一个 `IStream`。
- 同步方式：手动复位事件，**`INFINITE` 等待**。
- 没有：`OleFlushClipboard`、取消机制、`Preferred DropEffect`、`IAsyncOperation`。只宣告 `CB_STREAM_FILECLIP_ENABLED`、`CB_FILECLIP_NO_FILE_PATHS`（Linux 路径还有 `CB_HUGE_FILE_SUPPORT_ENABLED`，出处 13）。

缺口和修复记录（从代码和提交/问题标题推出，我没有逐条读 diff）：
- 响应失败路径不唤醒等待者；`req_fsize/req_fdata` 是共享缓冲，没有按流隔离；回复过大时漏释放。
- 提交记录（出处 11，只看了标题和日期）：2021 补文件内容请求输入检查；2022-09 “复制 0 字节文件”“上次复制后不能再次复制”“从远程 wordpad 复制连接中断”的修复；2024 修 `WaitForSingleObject` 返回值检查；2026 补服务器回复大小、范围、输入长度检查，修剪贴板格式缓冲重新分配；2026-12-03 每份文件清单重建 `IStream` 数组。
- 服务端协议实现问题（出处 10）：#12953 mstsc 在 `FILECONTENTS_RESPONSE` 后多发了 4 个零字节，造成服务端解析错位；#13130 带空格或非 ASCII 字符的目录名因百分号编码路径而内容丢失（macOS/Linux 的 uri-list 解码问题）；#12740 复制约 6 万个文件时客户端卡 17 秒（哈希表父目录查找慢），维护者说“剪贴板操作会阻塞整个会话，高延迟时期限几乎总会失败”；#13614 解析文件清单死循环。
- 我们的收获：每次读有期限和失败唤醒；每个流自己的缓冲；文件清单解析当不可信输入处理；大清单（数万项）的处理速度有门槛；零长度文件（`FD_FILESIZE` 加 0）单独测试；清单变化时旧流要明确失败。
- 搜索摘要里还看到 2026 年 FreeRDP 安全公告提到 `CliprdrStream_Read` 堆溢出（出处 25，**只看到搜索结果摘要，未读原文**，不要引用，仅提示这类函数要做边界检查）。

### 2.10 哪些程序只认 `CF_HDROP`，粘贴进去会怎样

- 微软文档的立场：现有文件用 `CF_HDROP`；接收文件的程序“一般也应处理 `FileContents`/`FileGroupDescriptor`”（出处 4）。
- 事实：很多程序只读 `CF_HDROP`。Firefox 曾不支持虚拟文件（Mozilla 有补丁，在没有 `CF_HDROP` 时去看 `FileGroupDescriptor`，出处 19）；Outlook 附件作为虚拟文件放在剪贴板，OutlookFileDrag 项目说“浏览器、多数 .NET/Java 程序不支持这个格式”（出处 19，社区/二手）。
- 后果（【推测】）：粘贴进这类程序时，程序查不到 `CF_HDROP`，按“剪贴板里没有文件”处理：Ctrl+V 无反应，或只粘贴文本（如果剪贴板里还带文件名文本）。**不会弹错误**，所以用户会以为我们坏了。
- 对策：
  - Explorer、桌面、Office 的“插入文件”这些常用目标都支持虚拟文件（Explorer 是标准目标，其他需实测）。
  - 20 MB 以内继续走现有 `CF_HDROP`（对这类程序可用）。超过 20 MB 的文件，在被控端工具条提示“该文件未下载，只能粘贴到资源管理器；其他程序请先粘贴到文件夹”，不写死程序名单。
  - 以后可选：粘贴前 `GetData` 时无法知道是谁在读，所以做不到“按需升级成 CF_HDROP”。若要支持，就在被控端界面提供“先下载到文件夹”按钮（等于文件传输入口）。

### 2.11 `windows-rs` 的 `#[implement]` 实现 `IDataObject` / `IStream`：现成例子和坑

- 已读：`#[implement(IValue)]` 加 `impl IValue_Impl for Value_Impl`；实现类型要求 `'static + Send + Sync`，因为“接口可能比创建者活得久、COM 调用可能重叠”；`Agile = false` 不强制线程亲和；状态不能借用栈上数据（出处 15，docs.rs 的最新版本页面，写的是 windows-core 0.101.0；**PeerDesk 现在用 `windows` 0.62，签名可能略有不同，开发时对着 0.62 的文档再核**）。
- 没找到官方 windows-rs 的 `IDataObject`/`IStream` 示例（搜索确认过，出处 16 之外的搜索结果）。找到的相近例子都是 `IDropTarget`：wry、wiard 的 `drag_drop.rs`（出处 16b、16c，读取 `CF_HDROP`）。可以参考它们对 `Option<&IDataObject>`、`FORMATETC` 的用法，但没有流的实现。
- 唯一找到的 Rust 虚拟文件实现是 virtual-file-transfer 0.1.0（MIT，Windows 专用，第一版，API 不稳定，只测了 Explorer，出处 21）。**建议只当参考设计和测试对手，不当依赖**：它的 API 面向“发起拖放”，数据源模型和我们的“远程按偏移读 + 期限 + 预取”不同；0.1.0 的成熟度风险也大。借鉴代码要在 `THIRD_PARTY_NOTICES.md` 注明 MIT。
- 坑（部分来自我对 windows-rs 的了解，【待核】；这些是写代码时的检查单，不是调研结论）：
  1. `Send + Sync` 要求：数据对象里的状态用 `Arc` 加锁或通道；不能放 `!Send` 的 `HWND`、COM 指针（需要的话包装成只在 STA 线程用的句柄，通过线程切换访问）。
  2. `ISequentialStream::Read`：要能返回 `S_FALSE`（成功码），所以 `Read` 在绑定里应是返回 `HRESULT`，不是 `Result<()>`。核对 0.62 的签名。`pv`/`pcbread` 是裸指针，要 `unsafe`，写 `// SAFETY:`，并且限制在系统接口文件里（项目 lint 规定）。
  3. `IStream` 有一堆方法（`Seek`、`SetSize`、`CopyTo`、`Commit`、`Revert`、`LockRegion`、`UnlockRegion`、`Stat`、`Clone`、`Write`）都要有实现（返回 `STG_E_ACCESSDENIED`/`E_NOTIMPL`）。
  4. `STGMEDIUM` 里的联合体字段是 `ManuallyDrop`，返回流时要自己设 `tymed = TYMED_ISTREAM`、`pstm`、`pUnkForRelease = None`。`GetData` 返回之后 STGMEDIUM 的所有权给调用方（它调 `ReleaseStgMedium`）。
  5. `HGLOBAL` 描述符：`GlobalAlloc(GMEM_MOVEABLE)` 并写入；格式 `lindex` 为 `-1` 的 `FORMATETC` 对 `FileGroupDescriptorW`。
  6. `EnumFormatEtc`：可用 Shell 的 `SHCreateStdEnumFmtEtc` 做枚举器，省得手写 `IEnumFORMATETC`。
  7. 所有 COM 对象的创建和 `OleSetClipboard` 必须在 STA 线程；`ComObject` 的引用计数 `Release` 可能在别的线程触发（Explorer 释放代理时由 COM 运行时调用）。
  8. `windows` crate 的 feature 要加：`Win32_System_Com`、`Win32_System_Ole`、`Win32_UI_Shell`、`Win32_System_Memory`、`Win32_System_Variant`（`VARIANT_BOOL` 在 `Win32_Foundation`）。现在 `Cargo.toml` 里只有 `Win32_System_DataExchange` 等，要补（未编译验证）。
  9. arboard 的 Windows 写入走 `OpenClipboard`/`SetClipboardData`；虚拟文件走 `OleSetClipboard`。两条路径不能同时抢剪贴板；切换时 arboard 会读到序号变化，要做防回声（现有设计是内容哈希，对虚拟文件要换成“清单哈希”）。`OleSetClipboard` 内部会清空再设置，序号会变不止一次。

---

## 3. 建议的 PeerDesk 模块划分

按项目规则：纯逻辑进 99% 覆盖率；系统胶水放平台层的系统接口文件，覆盖率排除并在 `scripts/coverage.sh` 写理由。具体 crate 目录以现有结构为准（`crates/core`、`crates/net`、`crates/platform`），下面只给名字和职责。

### 3.1 纯逻辑（可单元测试、可模糊测试，三个平台共用）

1. **`clipfiles::manifest`**：文件清单。
   - 数据：条目 { 相对路径、是否目录、大小、修改时间、可选属性 }。
   - 来源只有两个：本地扫描（复制端）和对端发来的清单（不可信）。
   - 校验：路径规范化与拒绝规则（2.5）、条目数上限、总路径长度（Windows 描述符 260 单元）、重复/冲突、父目录先于子项排序；校验失败给出**具体原因**（给界面用，不静默丢弃）。
2. **`clipfiles::win_descriptor`**（纯字节）：从清单生成 `FILEGROUPDESCRIPTORW` 字节（592 字节单项断言）、`FD_*` 标志选择、Unix 时间到 `FILETIME` 转换、`Preferred DropEffect` 的 4 字节。也能把字节解析回来，用于测试读回。
3. **`clipfiles::offer`**：一次复制的生命周期**显式状态机**：`Announced → Pinned(读取期间对端必须保留快照) → Reading → Done | Cancelled | Failed(原因) | Expired(被新复制替换)`。每个状态有出口和期限；每次读都有结论（成功、否定、超时、中止）并写日志。对应 RDP 里的 `Lock/Unlock Clipboard Data`（出处 13：为的是“剪贴板已变，文件流数据仍可被请求”），我们用 `offer_id` 做同样的事：新复制到来时，正在读的旧 offer 不被打断，直到读完或超期，再释放。
4. **`clipfiles::readahead`**：按偏移的读缓存和预取窗口：顺序读识别，窗口增长/收缩，缓存淘汰（Explorer 读走的部分释放），并发请求上限，取消（立即丢弃未完成的预取），每次读的期限和续期规则（有进展就续）。和网络无关，输入是“读请求”和“块到达事件”，输出是“要发的范围请求”和“可交付的字节”。
5. **`clipfiles::errors`**：把底层错误（对端断开、文件被改、没权限、超时、路径过长）归类成“给用户看的原因 + 建议”，并映射到各平台的返回码（Windows `HRESULT`、macOS `NSError`、Linux `errno`）。映射表本身是纯逻辑。
6. **`clipfiles::policy`**：分流决定：总大小 ≤ 20 MB 且条数 ≤ 1000 → 现有 eager 路径（`CF_HDROP`）；否则 → 虚拟文件路径；平台不支持 → 明确提示用文件传输。**阈值进配置，不写死**。

### 3.2 系统胶水（平台层，不进覆盖率，在各平台实机测试里验证）

- **`winclip_ole.rs`**（Windows）：STA 线程 + 消息循环；`#[implement]` 的 `DataObject`、`FileStream`、`EnumFormatEtc`、`AsyncCapability`；`RegisterClipboardFormat`；`OleSetClipboard`/`OleIsCurrentClipboard`/`OleSetClipboard(NULL)`。所有“决定”都调用 3.1 的纯逻辑，胶水里不放判断。与现有 `clipboard_sys.rs`（arboard）的关系：虚拟文件 offer 生效时，文本/图片仍走 arboard，但 arboard 的写入要和 OLE 所有权协调（见 2.11 第 9 条）。
- **`macclip_placeholder.rs`**（macOS）：`objc2` 实现 `NSFilePresenter`（类声明）、`NSOperationQueue`、`NSPasteboard`；创建占位文件、`writeObjects`、清理（第 5 节）。
- **`linuxclip_fuse.rs`**（Linux，以后）：FUSE 会话线程、剪贴板 `text/uri-list`。
- 胶水与逻辑之间的接口：一个 `FileSource` trait（`read_range(offer_id, index, offset, len, deadline) -> Result<Bytes, ClipError>`、`cancel(offer_id)`），生产实现走文件传输连接；测试实现读本地真实文件（或带延迟、丢包、断开的假网络，接 e2e 平台）。

---

## 4. 测试办法（不注入键鼠）

### 4.1 纯逻辑
- 单元测试：路径规范化和拒绝（含 Unicode、超长、保留名）、描述符字节（592 字节、`cItems`、标志、时间戳边界）、`Preferred DropEffect` 字节、`ReadAhead` 的顺序读/随机读/取消/超时/续期、`offer` 状态机的每个转移、错误映射。
- 模糊测试：文件清单解析（对端不可信输入；FreeRDP 的 #13614 死循环、#13130 解码不一致正是这一类）。
- 属性测试：任意清单经 `win_descriptor` 生成再解析应等于规范化后的原清单；任意读序列下 `ReadAhead` 交付的字节与源文件逐字节一致。

### 4.2 Windows 真实 COM（系统胶水，Windows 实机 CI，`[win]` 标记）
1. **进程内读回**：测试里在 STA 线程 `OleSetClipboard(我们的数据对象)`，然后另起一个线程（也 `OleInitialize`）调 `OleGetClipboard` 读回：枚举格式、读 `FileGroupDescriptorW`、对每个 `lindex` 取 `FileContents`、读流、校验字节哈希。
   - 但同进程读回可能走不到真实的跨进程封送路径（`OleGetClipboard` 在同一进程可能直接转发，文档只说“可能发起 RPC”，出处 17，**【推测】**），所以：
2. **跨进程读回**（关键）：测试二进制用命令行参数再启动自己作为“消费者进程”，消费者 `OleGetClipboard`，在后台线程模拟 Explorer（先 `GetAsyncMode`/`StartOperation`，再读流，`EndOperation`），把文件写到临时目录，退出码和哈希回报给测试。这条路径才覆盖封送、STA 排队、消息循环、重入。
3. **真 Explorer 路径，不发键鼠**（【推测】可行，需验证）：
   - 拖放路径：用 `IShellFolder`/`SHCreateItemFromParsingName` 取目标临时文件夹的 `IDropTarget`（`CreateViewObject`/`BindToHandler`），直接对它调 `DragEnter`/`Drop`，传入我们的 `IDataObject`。这是 Shell 自己的目标处理代码，走的是真正的虚拟文件提取逻辑，不需要鼠标。
   - 粘贴路径：对目标文件夹背景的上下文菜单对象（`IContextMenu`）调 `InvokeCommand("paste")`。这是 Shell 处理“粘贴”命令的入口，读的是剪贴板，也不需要键盘。
   - 这两条我没找到现成文档或例子，只是 Shell API 的常规用法，**【待实测】**。如果 CI 的 Windows 会话里无法做（比如没有交互桌面），退回到上面的 2。
4. **异常用例**：Explorer 取消（消费者提前释放流，检查对端读取是否在 1 秒内停止）；对端断开（`FileSource` 返回错误或永不返回，检查 `Read` 在期限内返回错误且 STA 线程仍响应其它调用）；清单中有零字节文件、空目录、深层目录、Unicode 名、超过 4 GiB 的稀疏文件（用 NTFS 稀疏文件当源，不用真写 4 GB）；连续 10 次粘贴后句柄数和内存不增长（virtual-file-transfer 做过这种检查，出处 21）。
5. **指标（进 e2e 门槛，只升不降）**：粘贴后首字节时间、稳态吞吐（对比同链路上文件传输连接的吞吐，粘贴要不低于它的某个比例）、粘贴期间 STA 消息延迟（防堵塞）、取消到对端停读的时间、断网到 `Read` 返回错误的时间、内存峰值与文件大小无关。具体数值等第一次量完再定，写入 `docs/testing-v1.md`。

### 4.3 macOS
- 用真实 `NSPasteboard`（独立名字的 pasteboard 或通用 pasteboard 在专用 CI 机器上），让一个“读者”进程模拟 Finder：先对占位文件调用 `NSFileCoordinator coordinateReadingItemAtURL:`（和 FreeRDP 注释里说的 Finder 行为一致，出处 22），检查下载是否在读取期间完成、读到的字节正确、取消后文件被清理。
- 真 Finder 的行为（⌘V、右键粘贴、拖动）无法在无键鼠注入的前提下自动化，列为**人工实测清单**（第 5.4 节），不进 CI 门槛，不允许因为“自动测不了”就跳过。

---

## 5. macOS 结论

### 5.1 `NSFilePromiseProvider` 放到通用剪贴板，Finder 的粘贴会兑现吗？

**结论：不会，不能依赖它。** 证据（都是【社区/二手】，没有 Apple 官方说明）：
- Apple 开发者论坛，2021-06：有人把 `NSFilePromiseProvider` 写入通用剪贴板，`fileNameForType:` 被调用，但剪贴板里 `com.apple.pasteboard.promised-file-name` 为空，“Finder 不能粘贴，所以 `writePromiseTo` 永远不会被调”（出处 26）。另一帖直接问“Finder 支持 NSFilePromiseProvider 吗？我猜至少粘贴不支持”，没有任何回复（出处 27）。
- Zerohop 项目 PR：“Finder 不粘贴文件承诺”，改用 File Provider（出处 28）。
- Adit（一个 RDP 客户端）的 PR：在测试的 macOS 26 上 Finder 对承诺**禁用“粘贴”（⌘V）**，只有从工具栏拖到 Finder 可用（出处 29）。
- Apple 的文档页面我无法读取（网页工具只返回标题），所以 `NSFilePromiseProvider`/`NSPasteboard` 的官方文字和 `com.apple.pasteboard.promised-file-url` 的说明**没有核对到原文**。论坛帖和 Adit 的描述都提到该类型出现在拖放的 pasteboard 里（出处 26、30），但没有证据说明 Finder 的粘贴会处理它。
- **拖放**（不是粘贴）Finder 是兑现承诺的，Adit 的真机测试：拖动前 0 次内容请求，放下后 17 次，SHA-256 一致（出处 29）。如果以后要做“从远程窗口把文件拖到本机 Finder”，用承诺是对的路。

### 5.2 现有远程桌面客户端怎么做

- **FreeRDP macOS 客户端**【已读原文，出处 22、22b】（Apache-2.0）：
  - 不是 FUSE，也不是文件承诺。收到服务器文件清单后，在一个专用下载目录里创建**占位文件**，把它们作为 `NSPasteboardItemTypeFileURL` 的项目放到通用剪贴板（`writeObjects:`，`prepareForNewContentsWithOptions:NSPasteboardContentsCurrentHostOnly`，注释说原因是 Universal Clipboard 会立刻读新内容）。
  - 每个占位文件注册一个 `NSFilePresenter`（`[NSFileCoordinator addFilePresenter:]`）。注释说读取方（Finder）“通过文件协调声明自己要读”，系统于是回调 `relinquishPresentedItemToReader:`；回调里**先下载，再调 `reader(nil)`**，所以读取方一直等到内容写完。下载在单线程 `NSOperationQueue` 上，不阻塞主线程。
  - 失败时删占位文件（“宁可没文件，也不要空文件”）；新复制到来时旧请求失败；`detach` 先让数据提供者失效再等下载队列空；旧版本保留一份引用（“Finder 可能还在从旧的复制”）；清理崩溃遗留的目录（按已死 PID）。
  - 只把顶层条目放进剪贴板；目录是“写出其下全部文件”；仅 macOS 11+。
- **Devolutions（RDM Mac，基于 FreeRDP）**【社区/二手，出处 31】：复制远程文件时建一个 0 字节临时文件并告诉 Finder，粘贴时用“用户态 API”边下边给，说“Finder 不允许粘贴磁盘上不存在的文件”，“虚拟文件系统在 macOS 上不合适（要内核扩展）”；限制：一次只能一个文件、最大 4 GB（beta 阶段说明）。
- **Zerohop**【社区/二手，出处 28】：File Provider 扩展，占位文件放进剪贴板，Finder 第一次读占位文件时触发传输；要 macOS 13+，用户必须在系统设置里手动启用扩展；任何程序读占位文件都会触发传输；复制等待期间 File Provider 数据库保留文件名；在 macOS 27 上用 37 MB 文件和 12 个文件的文件夹测试成功；macOS 13 到 26 没测。
- **Microsoft Remote Desktop for Mac / Windows App**：没有找到微软对实现的说明。用户反馈有粘贴到 Finder 报错 -43（文件不存在），用户的推断是文件没有先落地（出处 32，非官方）。**不能据此说它怎么做**。
- **Jump Desktop**：官方发布说明提到 7.1 加入了 RDP 的文件和文件夹复制粘贴，也有用户抱怨有时不灵（出处 33）；实现方式未公开。
- **AnyDesk**：文档说传输完成后弹出 Finder 窗口显示收到的文件（出处 34）；这不是惰性粘贴。
- **Parallels Client**：没有找到可靠资料，不写结论。
- `com.apple.pasteboard.promised-file-url`：只见于拖放 pasteboard 的类型列表（出处 26、30），未见有人证明 Finder 粘贴会读它；放到“不能依赖”一类。

### 5.3 办法对比

| 办法 | 能不能让 Finder ⌘V 粘贴 | 流式、有进度 | 成本和风险 |
|---|---|---|---|
| A. 文件承诺放通用剪贴板 | **不能**（证据见 5.1） | – | 放弃 |
| B. 占位文件 + `NSFilePresenter`/`NSFileCoordinator`（FreeRDP） | 据 FreeRDP 作者说可以，**【待实测】** | Finder 等待读取，期间是否显示进度要看；读返回前 Finder 是“等着”的 | 纯 objc2 就能做，不需要额外二进制和用户授权；Apache-2.0 可借鉴；大文件 Finder 长时间等待的体验未知 |
| C. 0 字节临时文件 + 粘贴时下载（Devolutions 描述） | 能 | 描述不详 | 和 B 其实同类，细节没公开 |
| D. File Provider 扩展（Zerohop） | 能（作者测了 macOS 27） | 系统管理 | 要做 app extension（**违反“只发两个二进制”的现有规则，需要产品负责人决定**）、要签名、要用户手动启用、macOS 13+；读占位文件任何程序都会触发下载 |
| E. 懒提供 `public.file-url` 数据（`NSPasteboardItemDataProvider`） | 能（真实文件 URL） | 没有：要在 Finder 取数据那一刻同步下载完整文件 | 简单；阻塞时机和线程不明，只适合中小文件，**【待实测】**；`provideDataForType` 的细节没读到官方原文 |
| F. FSKit / macFUSE 虚拟文件系统 | 能 | 好 | Devolutions 说 VFS 在 macOS 不合适；FSKit 的版本和授权要求我没读到官方页面，**不下结论** |

### 5.4 结论和必须实测的点

**能做**：B（FreeRDP 方式）是首选，因为（1）已有 Apache-2.0 的先例代码，（2）不引入额外二进制、不需要用户去系统设置里启用扩展，（3）和我们“20 MB 以内先落地真实文件”共用占位目录管理。

**不能做**：文件承诺走通用剪贴板；不要把时间花在这条路上。

**写生产代码之前，用一个最小实测程序回答（人工在真机上做，macOS 版本至少 13、14、15、26 各一台）**：
1. Finder 的 ⌘V、右键“粘贴项目”、“编辑 > 粘贴项目”，是否都会触发 `relinquishPresentedItemToReader:`？拖动呢？
2. 回调里阻塞 30 秒、5 分钟、几个 GB 的下载时，Finder 的表现：进度条、转圈、是否被判“无响应”、是否有超时；用户在 Finder 里取消，我们能不能知道（回调线程被打断？文件被删？）。
3. 占位文件在下载前是否可能被 Finder 当“空文件”复制走（FreeRDP 注释里的“宁可没文件，也不要空文件”暗示有这个风险）。
4. 多个文件、文件夹（FreeRDP 只放顶层条目，目录读取时一次写出全部子文件，所以文件夹粘贴时 Finder 等待的是“整个目录下载完”，大文件夹的体验要量）。
5. 其他程序读占位文件（Mail 附件、浏览器上传、Preview、终端 `cp`）：会不会走协调读；不走会读到空文件。
6. 沙盒和签名：我们的被控端是否沙盒化、是否公证对文件协调有影响（我没有读到相关资料）。
7. Universal Clipboard：`CurrentHostOnly` 是否必须；设了之后是否影响用户在别的苹果设备上的剪贴板。
8. 崩溃后的清理、多次复制的旧 offer、对端断线时的占位文件清理。
9. 我们自己的“控制端是 Mac 时接收被控端的文件”和“被控端是 Mac 时接收控制端的文件”都用同一套逻辑，要各测一次。

**如果实测 1–3 不通过**：退到 E（小中文件）+ 明确提示“超过 N MB 请用文件传输”，并把 D（File Provider）作为需要产品负责人拍板的选项报上去。

---

## 6. Linux 概要（以后才做）

【已读原文：出处 23 FreeRDP、出处 24 xrdp；摘要工具读取】

- **FreeRDP**（`client/common/client_cliprdr_file.c`）：
  - 为每个会话建临时目录，启动一个 FUSE 线程（`fuse_session_new`、`fuse_session_loop`），Linux 用 `-oauto_unmount`，进程崩溃不留挂载。
  - 服务器的文件清单 → inode 表：每份复制一个以 `clipDataId` 命名的目录，每个 `FILEDESCRIPTORW` 成为节点，反斜杠转斜杠，记录大小和修改时间。
  - `lookup`/`getattr` 在不知道大小时发 `FILECONTENTS_SIZE`；`read` 单次限制 8 MiB，发 `FILECONTENTS_RANGE`；**FUSE 回调不阻塞**，请求挂在以 `streamId` 为键的表里，回复到达时再 `fuse_reply_*`；失败回 `EIO`。该路径**没有超时**，请求会一直挂到选择区被清除。
  - 剪贴板格式：把 FUSE 路径写成 `text/uri-list`（`file:///…`），读本地剪贴板时按换行拆开、去前缀、URL 解码、递归目录。
  - 锁：服务器宣告 `CB_CAN_LOCK_CLIPDATA` 时发 Lock/Unlock，使粘贴期间对端保留快照；`clear_selection` 先放锁再 `fuse_lowlevel_notify_inval_inode`，避免和 FUSE 回调死锁。
- **xrdp**（`sesman/chansrv/clipboard_file.c`）：
  - 从客户端复制的文件通过 FUSE 挂载路径暴露，剪贴板文本指向该路径；读本地文件前检查路径是否已在 FUSE 里，**防止读自己造成死锁**。
  - 文件清单限 64K 条、名字限 260 单元；`text/uri-list` 处理 `file://` 和百分号编码；忽略 GNOME 的 copy/cut 动词；没有超时，只有“仍在等回复”的警告。
- **要点**：
  - Linux 做法和 Windows 一样：清单先发，内容读时拉；FUSE 是 Linux 上的“虚拟文件”机制。需要 libfuse 和 `fusermount`（用户态挂载），打包和权限（容器、无 `/dev/fuse` 的环境）要提前评估。
  - 写入 `text/uri-list` 和 GNOME 的 `x-special/gnome-copied-files` 才能让常见文件管理器粘贴（xrdp 的摘要提到处理后者，FreeRDP 的摘要里没出现，用 `uri-list`；文件管理器各自的差异【待实测】）。Wayland 下 `text/uri-list` 剪贴板可用，细节不同，以后做时单独查。
  - Rust 侧可能用 `fuser` crate，我**没有核对**它的许可证和维护状态。
  - FreeRDP 的 `#12740`（几万文件时哈希表查找慢，客户端卡 17 秒，出处 10）提醒：inode 表和父目录查找要用高效索引。
  - 我们的 e2e 里要加：FUSE 读超时、挂载失败给原因（不静默降级）。

---

## 7. 出处列表

**Microsoft 文档（已读原文）**
1. Shell Clipboard Formats — https://learn.microsoft.com/en-us/windows/win32/shell/clipboard
2. FILEDESCRIPTORW — https://learn.microsoft.com/en-us/windows/win32/api/shlobj_core/ns-shlobj_core-filedescriptorw
3. IDataObjectAsyncCapability — https://learn.microsoft.com/en-us/windows/win32/api/shldisp/nn-shldisp-idataobjectasynccapability
4. Shell Data Object — https://learn.microsoft.com/en-us/windows/win32/shell/dataobject
4b. Handling Shell Data Transfer Scenarios（含虚拟文件、异步拖放、delete-on-paste）— https://learn.microsoft.com/en-us/windows/win32/shell/datascenarios
5. Raymond Chen，What a drag: Dragging a virtual file (HGLOBAL edition) — https://devblogs.microsoft.com/oldnewthing/?p=23083
6. OleSetClipboard — https://learn.microsoft.com/en-us/windows/win32/api/ole2/nf-ole2-olesetclipboard
7. OleFlushClipboard — https://learn.microsoft.com/en-us/windows/win32/api/ole2/nf-ole2-oleflushclipboard
8. ISequentialStream::Read — https://learn.microsoft.com/en-us/windows/win32/api/objidl/nf-objidl-isequentialstream-read
12. IDataObjectAsyncCapability 的“Dragging and Dropping Shell Objects Asynchronously”一节（同 4b）
12b. MS-RDPECLIP File Contents Request PDU — https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpeclip/cbc851d3-4e68-45f4-9292-26872a9209f2
13. MS-RDPECLIP Lock Clipboard Data PDU — https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpeclip/150bac72-bc7f-42e5-9e8e-cb5a0ddc7dbc ；File Contents Response PDU — https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpeclip/df87c178-ab02-471a-acde-bb921aa1af85
14. OleInitialize — https://learn.microsoft.com/en-us/windows/win32/api/ole2/nf-ole2-oleinitialize
16. Single-Threaded Apartments — https://learn.microsoft.com/en-us/windows/win32/com/single-threaded-apartments
17. OleGetClipboard — https://learn.microsoft.com/en-us/windows/win32/api/ole2/nf-ole2-olegetclipboard

**FreeRDP（Apache-2.0；网页摘要读取，不是逐行原文）**
9. client/Windows/wf_cliprdr.c — https://github.com/FreeRDP/FreeRDP/blob/master/client/Windows/wf_cliprdr.c （读取地址 https://raw.githubusercontent.com/FreeRDP/FreeRDP/master/client/Windows/wf_cliprdr.c ）
10. FreeRDP 问题：#12740 https://github.com/FreeRDP/FreeRDP/issues/12740 ，#13130 https://github.com/FreeRDP/FreeRDP/issues/13130 ，#12953 https://github.com/FreeRDP/FreeRDP/issues/12953 ，#13614（只看到标题，未读正文）https://github.com/FreeRDP/FreeRDP/issues/13614
11. wf_cliprdr.c 提交历史（只看到标题和日期）— https://github.com/FreeRDP/FreeRDP/commits/master/client/Windows/wf_cliprdr.c
22. client/common/client_cliprdr_file_apple.m — https://github.com/FreeRDP/FreeRDP/blob/master/client/common/client_cliprdr_file_apple.m ；22b. client_cliprdr_file_apple.h 同目录
23. client/common/client_cliprdr_file.c（FUSE 与 Apple 分支）— https://github.com/FreeRDP/FreeRDP/blob/master/client/common/client_cliprdr_file.c
25. 搜索摘要里的 FreeRDP 安全公告（未读原文，不引用）

**其他**
15. windows-core `#[implement]` — https://docs.rs/windows-core/latest/windows_core/attr.implement.html
16b. wry（IDropTarget 示例）— https://docs.rs/crate/wry/0.48.0/source/src/webview2/drag_drop.rs ；16c. wiard — https://docs.rs/crate/wiard/0.8.1/source/src/drag_drop.rs （只看到搜索摘要，未打开）
18. Mozilla bug 203307（评论“Shell 只调 IStream::Read”）— https://bugzilla.mozilla.org/show_bug.cgi?id=203307 （只看到搜索摘要，未打开）
19. Mozilla bug 1745743 / 580928 与 OutlookFileDrag — https://bugzilla.mozilla.org/show_bug.cgi?id=1745743 ，https://github.com/tonyfederer/OutlookFileDrag （只看到搜索摘要，未打开）
20. arboard Windows 后端 — https://docs.rs/crate/arboard/latest/source/src/platform/windows.rs （只看到搜索摘要，未打开）
21. virtual-file-transfer（MIT，Rust）— https://github.com/hrtkysd/virtual-file-transfer ，公告 https://users.rust-lang.org/t/announcing-virtual-file-transfer-0-1-0-windows-virtual-file-drag-and-drop-and-clipboard-support/143075
24. xrdp clipboard_file.c — https://github.com/neutrinolabs/xrdp/blob/devel/sesman/chansrv/clipboard_file.c
26. Apple 开发者论坛：How to add a NSFilePromiseProvider to the NSPasteboard — https://developer.apple.com/forums/thread/683081
27. Apple 开发者论坛：Does the finder support NSFilePromiseProvider? — https://developer.apple.com/forums/thread/683382
28. Zerohop PR #13 — https://github.com/ayubjon-dev/zerohop/pull/13
29. Adit PR #257 — https://github.com/weironz/adit/pull/257
30. Apple 开发者论坛 thread 792249（只在搜索摘要里看到，未打开）— https://developer.apple.com/forums/thread/792249
31. Devolutions，Copy/paste in and out of embedded RDP sessions for RDM Mac — https://devolutions.net/blog/copy-paste-in-and-out-of-embedded-rdp-sessions-for-rdm-mac/
32. Apple 社区 -43 报错 — https://discussions.apple.com/thread/252152210 ；MacRumors — https://forums.macrumors.com/threads/copy-and-paste-files-between-microsoft-rdp-and-macos.2276385/ （只看到搜索摘要，未打开）
33. Jump Desktop 发布说明 — https://jumpdesktop.com/redir/new_mac_inapp/index-80221.html （只看到搜索摘要，未打开）
34. AnyDesk 文件管理和传输 — https://support.anydesk.com/file-manager-and-file-transfer （只看到搜索摘要，未打开）
35. regi PR #30（macOS 剪贴板入向文件和“承诺”想法）— https://github.com/mcuelenaere/regi/pull/30

**没有读到、因此文中没有下结论的**：Apple 官方文档页面（`NSFilePromiseProvider`、`NSPasteboard`、File Provider、FSKit 的网页内容工具只返回标题）；Microsoft Remote Desktop for Mac / Windows App 与 Parallels Client 的实现；Explorer 粘贴时的实际调用序列和块大小。

---

## 8. 第一步建议（给下一步实现）

1. 先做 3.1 里的纯逻辑和 4.1 的测试（`manifest`、`win_descriptor`、`offer`、`readahead`），不依赖任何平台。
2. Windows 胶水：先做“只读最小版本”（一个文件，FILEDESCRIPTOR + FILECONTENTS，方案 A 的阻塞读，带期限），用 4.2 的第 2 项跨进程读回验证；再加异步接口、文件夹、取消。每步量 4.2 第 5 项的指标。
3. macOS：先做第 5.4 节的最小实测程序（半天工作量），根据结果再定 B 还是退到 E。
4. `THIRD_PARTY_NOTICES.md`：借鉴 FreeRDP（Apache-2.0）要登记；若参考或复制 virtual-file-transfer（MIT）代码也要登记。登记时写清借鉴的文件和范围，保留原版权声明。
5. 需要产品负责人决定的两件事：（a）macOS 是否接受 File Provider 扩展（违反“只发两个二进制”的现有约定）作为 B 失败后的备选；（b）剪切（移动）语义是否要支持。
