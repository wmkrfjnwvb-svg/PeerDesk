# 调研：在 Mac mini 上给不同人各开一个专属 Chrome，经 PeerDesk 分享

日期：2026-12-06。读者：产品负责人、主会话，用于一周内做决定。
范围：只调研和实测，没有改仓库，没有编译 Rust。

可信度标记：
- **[实测]** 在这台 Linux 机器上跑出来的数，脚本在文末。
- **[原文]** 我读到了原始文档或源码。
- **[二手]** 搜索结果摘要、博客、论坛，没读到原文，或来源不权威。
- **[推测]** 我的推断或印象，没有出处，需要验证。

重要的限制：
- Mac 上我一台机器都没有，所有 macOS 行为都是 [原文]、[二手] 或 [推测]。macOS 上的第一件事是复测第 1 节的数。
- WebFetch 读不了 JS 渲染的页面（Chrome Enterprise 策略页、Kasm 文档等），所以策略的原文改读 Chromium 源码里的 `*.yaml` 策略定义。

---

## 0. 结论摘要（先看这里）

1. **第 1 周交付 CDP 路线**：每人一个 `--headless=new` 的 Chrome 进程，`--user-data-dir` 隔开，PeerDesk 被控端当 CDP 客户端取帧、注入输入，浏览器外壳（标签页、地址栏、下载、文件选择）由我们的客户端自己画。
   - 这是唯一一条在 macOS 上**不碰全局键鼠焦点**的路线：输入走 CDP，而不是系统事件，所以几个人同时用、主人同时用 Mac，天然互不抢。
   - 画面质量和延迟够用：Linux 实测 1280×800 下 jpeg 80，键盘输入到出帧 p50 约 38 ms，滚动 p50 约 49 ms，滚动和动画稳定 60 fps。
2. **CDP 路线的代价**：
   - 画面是逐帧 jpeg，没有帧间压缩：整屏变化时 125 KiB/帧（q80），60 fps 约 60 Mbps，必须靠 ack 节流和降质量。
   - 浏览器外壳要自己做。
   - 输入保真度有几处要在 macOS 上验证（Cmd 快捷键、下拉框 popup、右键菜单）。
3. **窗口 + 虚拟显示器 + `CGEventPostToPid` 路线做不到真隔离，不要作为第 1 周目标。**
   - 二手资料（Cua 2026-04 的博客，bridge.surf）一致说：`postToPid` 对 Chrome 页面内容的鼠标事件不可靠，Chrome 在渲染进程入口过滤合成事件，右键被当成左键。
   - 要靠私有的 SkyLight 接口加"激活"把戏才能用，而且这些把戏会短暂改变前台应用，不是真后台。
   - 鼠标光标本身是全局唯一的。
4. **Mac 上跑 Linux 虚拟机是最强的隔离，作为第 2 阶段（第 3～6 周）的"高隔离档"。**
   - 虚拟机里跑同一份 PeerDesk Linux 被控端（X11 + XTest，已有），本来就是我们已经支持的路径。
   - 要新增：Virtualization.framework 管理、签名权限、镜像分发。它和"只发两个二进制"不直接冲突，但要发一个约 1～2 GB 的镜像（[推测]）。
   - Google 官方已于 2026 年发 Linux arm64 版 Chrome（[原文]：官方博客承诺 Q2 2026 上线；[二手]：OMG Ubuntu 说已上线，来源之间有出入，需要自己核实）。
5. **安全不能只靠 Chrome 企业策略。**
   - **[实测]** 本机测了：`--proxy-server` 本身挡不住 `localhost` 和 `127.0.0.1`（Chrome 对回环地址默认绕过代理），必须加 `--proxy-bypass-list=<-loopback>`；加了之后本机端口和私网 IP 都被代理拒绝。`file://` 不走代理，要靠 CDP `Fetch` 拦截（实测可挡）或企业策略 `URLBlocklist`。
   - 组合方案：本地代理拒绝私有地址（含 DNS 解析后的结果）+ `<-loopback>` + CDP `Fetch` 拦截 `file:` / `chrome:` / `devtools:` 等 scheme + `Browser.setDownloadBehavior` 把下载限制到专属目录。企业策略做第二道，不做唯一一道。

---

## 1. CDP 路线

### 1.1 画面：`Page.startScreencast`

**接口事实 [原文]**（`ChromeDevTools/devtools-protocol` 的 `pdl/domains/Page.pdl`，标记为 experimental）：
- 参数：`format`（jpeg/png）、`quality`（0～100）、`maxWidth`、`maxHeight`、`everyNthFrame`、
  `maxFramesInFlight`（默认 3，超过后必须 `screencastFrameAck` 才会再发）、
  `sendLastFrame`（"ack 到达时立即发出最近缓存的一帧，用性能换更低的延迟"）。
- 逐帧 ack 是必须的：`maxFramesInFlight` 默认 3，不 ack 就停。[实测] 不 ack 时 3 秒内只收到 3 帧，正好是这个默认值。
- `sendLastFrame` 对我们很重要：它解决"页面静止后最后一帧丢了"的问题，也就是"静止后必须马上补清晰"。
- 帧只在页面内容变化时产生，静止时不发 [实测：打字场景 3.4 fps，等于每次按键一帧]。
  这很适合远程桌面"大部分时间静止、突然爆发"的特点。

**实测环境**：Linux，4 核，Playwright 1.63.0 自带 Chromium 153.0.8010.12（`chromium.launch()` 无参数，是无头模式），视口 1280×800，loopback，Node 里直接收帧，没有网络。
**这些数是 Linux 参考值，macOS 上会不同**，尤其是 CPU 和延迟。

测试页：固定顶部一个灰度方块，每次按键或每次 scroll 事件就换一个灰度值（序号编码）；正文 400 行文字加小图。
延迟 = 从发出 CDP 输入命令，到收到第一帧"方块灰度等于这次输入对应的值"（离线用 PIL 解码 jpeg 判断）。
所以这个延迟包含：CDP 命令到渲染进程、页面事件处理、合成、jpeg 编码、传回 Node。**不含**网络、客户端解码、显示。

| 场景 | 质量 | 帧率 | 每帧字节（均值） | 码率 | 帧间隔 p95 |
|---|---|---|---|---|---|
| CSS 动画 5 秒（整屏重绘） | jpeg 80 | 59.3 fps | 123.8 KiB | 60 Mbps | 24 ms |
| 同上 | jpeg 95 | 59.1 fps | 185.4 KiB | 90 Mbps | 31 ms |
| 连续滚动 5 秒（每 16 ms 一个 wheel） | jpeg 80 | 60.0 fps | 124.8 KiB | 61 Mbps | 22 ms |
| 同上 | jpeg 95 | 59.9 fps | 186.2 KiB | 91 Mbps | 23 ms |
| 打字（每 300 ms 一键，30 键） | jpeg 80 | 3.4 fps | 128.2 KiB | 3.6 Mbps | — |
| 同上 | jpeg 95 | 3.4 fps | 185.2 KiB | 5.2 Mbps | — |

输入到出帧延迟（30 次/组）：

| 输入 | 质量 | p50 | p95 | 最大 |
|---|---|---|---|---|
| 键盘（keyDown+keyUp） | jpeg 80 | 38 ms | 45 ms | 47 ms |
| 键盘 | jpeg 95 | 33 ms | 50 ms | 50 ms |
| 单次滚轮 wheel | jpeg 80 | 49 ms | 78 ms | 82 ms |
| 单次滚轮 wheel | jpeg 95 | 48 ms | 75 ms | 83 ms |

读数时要注意：
- jpeg 80 和 95 的延迟没有可测出的差别（差距在噪声内），所以质量选择只影响字节数：95 比 80 大约多 50%。
- 测试页本身很"重"（文字加 400 个小图，满屏细节），所以单帧 125 KiB 偏大；普通文档页会小很多。需要在真实页面（长文章、IDE 类 Web 应用、视频页）上再量一遍，**我没有量**。
- 60 Mbps 不能直接发给用户。带宽受限时必须用 ack 做拍速（我们的码率控制决定什么时候 ack），降 `quality` 或 `maxWidth/maxHeight`。`everyNthFrame=2` [实测] 3 秒收到 78 帧，约减半。
- 每个场景只跑了一次，没有多次重复，没有给误差范围。按项目的"量尺要分得出好坏"标准，这些是**定性参考值，不是门槛数据**。

**CPU [实测，粗]**：整屏动画 60 fps 时，Chromium 全部进程 5 秒共用 8 CPU 秒（约 1.6 核，4 核机器）；同一动画不开 screencast 是 1 CPU 秒/5 秒（约 0.2 核）。`ps cputimes` 精度只有整秒，所以只能说"开 screencast 的整屏高帧率场景大约多占 1.4 核"。静止页面几乎不占。这在 Mac mini 上是每个专属 Chrome 的成本，需要在 macOS 上复测，并看 GPU 是否能分担 jpeg 编码。
**多路并发 [推测]**：每人一个进程，整屏动画场景下 4 个人会吃满 4～6 核，所以要限制帧率（例如 30 fps）。

**还有别的取帧办法吗**
- `Page.captureScreenshot` [实测]：jpeg80 20 fps，png 15 fps，比 screencast 的 60 fps 低很多，只适合"静止后补一张高清"。
- `HeadlessExperimental.beginFrame` [实测]：当前 Chromium 153 里调用报错（命令只在特定的 headless 模式可用）。这是已知被弃用的路线，不要依赖。
- `format: png` 的 screencast [实测]：5 秒收到 295 帧，帧率不降，但每帧更大，没有测字节。适合静止后补无损，不适合连续流。
- 用 Chrome 的 tab capture 或页面内 WebRTC 取到 H.264 流 [推测]：能拿到带帧间压缩的视频，码率比逐帧 jpeg 低一个量级，但需要扩展或页面注入，headless 下是否可用我没验证。可作为第 3 周以后的优化研究项，不进第 1 周。
- 先解 jpeg 再用 VideoToolbox 编 H.264，接入现有编码管线 [推测]：能复用现有传输层（码率控制、NACK、FEC），代价是多一次 jpeg 解码加转换。这是我推荐的第 2～3 周工作：让传输层的拥塞控制决定帧的去留，而不是让 Chrome 自己编码。**关键决策点：第 1 周是直接发 jpeg 帧，还是转 H.264，需要产品负责人定。** 我的建议是第 1 周直接走 jpeg 帧（只在 `quality` 上做自适应），因为这样端到端最快通；H.264 转码放第 2 周。

### 1.2 输入

**接口 [原文]**：`Input.dispatchMouseEvent`、`dispatchKeyEvent`、`insertText`、`imeSetComposition`、`dispatchDragEvent`、`setInterceptDrags` 都在 `browser_protocol.pdl` 的 Input 域。**我没有逐条读 Input 域原文**，下面的保真度判断里，[实测] 只覆盖了打字和滚轮，其余是 [推测]，要在 macOS 上用真 Chrome 逐项过。

| 项目 | 判断 | 可信度 |
|---|---|---|
| 普通字符、回车、退格 | `dispatchKeyEvent` + `text` 字段可用，30 次打字都出现了对应画面变化 | [实测] |
| 滚轮、鼠标点击、移动 | wheel 实测可用；点击、悬停应同理 | [实测]（wheel）、[推测]（其余） |
| Cmd+C/V/A/X/Z（macOS 编辑快捷键） | 渲染进程不会把 Cmd+C 自己变成复制命令。macOS 上编辑命令靠菜单项或 key binding，CDP 的 `dispatchKeyEvent` 有 `commands` 字段（如 `["copy"]`）专门用来补这个。需要客户端把 Cmd+C 翻译成 `commands`。 | [推测]，需验证 |
| 粘贴 | 最稳的做法：客户端读自己的剪贴板文本，用 `Input.insertText` 插入；富文本和图片粘贴要走别的办法 | [推测] |
| 复制到客户端 | 用 `Runtime.evaluate("getSelection().toString()")` 取选中文字；`navigator.clipboard` 需要权限 | [推测] |
| 输入法（中文） | `imeSetComposition` + `insertText` 是为此设计的，需要客户端把组合态转发过来；这是和国内用户最相关的一项，需要专门测 | [推测] |
| 拖拽 | 页面内拖拽可用鼠标事件序列；拖文件进页面要 `Input.dispatchDragEvent` 加 `setInterceptDrags` | [推测] |
| 右键菜单 | 页面右键事件可发；但**浏览器原生右键菜单画不出来**（它是 Chrome 外壳的一部分，不在 screencast 里），客户端需要自己做一个简化菜单（复制、粘贴、在新标签打开链接） | [推测] |
| `<select>` 下拉弹层、日期选择器 | 它们在一些模式下是独立的弹层窗口，不在页面帧里。**这是最大的未知项**，要在 macOS 上用真 Chrome 实测；备选是页面注入脚本把 `<select>` 换成自绘控件 | [推测] |

### 1.3 浏览器外壳：哪些要客户端自己画，用什么接口

screencast 只给页面内容，所以以下都是我们的客户端（或被控端协调器）的事：

| 外壳元素 | 用什么 CDP | 说明 | 可信度 |
|---|---|---|---|
| 标签页列表、新窗口、弹窗 | `Target.setDiscoverTargets`（[实测] 调用成功）、`Target.targetCreated/Destroyed/InfoChanged`，`Target.activateTarget`、`Target.closeTarget`、`Target.createTarget` | 客户端画标签栏；每个 page target 单独 `startScreencast`（或只对当前标签开） | 接口 [实测] 可调，行为 [推测] |
| 地址栏、前进后退、刷新 | `Page.navigate`、`Page.navigateToHistoryEntry`、`Page.getNavigationHistory`、`Page.reload` | 地址栏文字变化来自 `Page.frameNavigated`；输入地址要过 URL 校验（见第 5 节） | [推测] |
| 文件选择框（上传） | `Page.setInterceptFileChooserDialog`（[实测] 可调；[原文] 事件 `Page.fileChooserOpened` 带 mode 和 backendNodeId） | 客户端弹出自己的选文件界面，把文件**传到被控端的专属目录**，再用 `DOM.setFileInputFiles` 填入。需要一条文件传输通道（不在第 1 周） | 原文 + 推测 |
| 下载 | `Browser.setDownloadBehavior`（[实测] 可调），可设 `downloadPath`、事件 `Browser.downloadWillBegin/downloadProgress` | 下载落到专属目录，客户端画进度条，需要时再传给对方 | 接口 [实测]，其余 [推测] |
| 权限弹框（摄像头、通知、剪贴板、地理位置） | `Browser.setPermission`（[实测] 可调）、`Browser.grantPermissions` | 默认全部 deny，由主人预先设定，不弹给对方；对方想开的权限走"请求"流程让主人批准 | [推测] |
| JS 对话框 alert/confirm/prompt、beforeunload | `Page.javascriptDialogOpening` / `Page.handleJavaScriptDialog` | 客户端画一个对话框 | [推测]（接口名称对，没读原文细节） |
| 扩展、扩展图标 | 无 CDP 接口显示扩展弹窗 | 第 1 周不支持扩展 UI；已装的扩展内容脚本照常工作 | [推测] |
| 登录态保留 | `--user-data-dir` 目录内的 Cookies 等 | 每个专属 Chrome 一个目录，自然保留；Chrome 136 起，`--remote-debugging-port/pipe` 对默认目录不再生效，所以非默认目录是必须的，本来就符合我们的设计 | [原文]（developer.chrome.com 博客，2025-03-17，经搜索摘要；非全文通读） |
| 密码管理、自动填充弹层 | 没有 CDP 接口 | 不支持 | [推测] |

**连接方式建议**：用 `--remote-debugging-pipe`（管道），而不是本地 TCP 调试端口。调试端口是本机任何进程都能连的后门，而且别人能借它拿到 cookie；管道只有我们的被控端进程能用。[推测，理由合理但没读到对比文档]

### 1.4 headless=new 还是有窗口放到屏幕外

| | `--headless=new` | 有窗口，放屏幕外 |
|---|---|---|
| 抢焦点、Dock 图标、打扰主人 | 不会 [推测] | 有风险：窗口出现、Dock 图标、可能被主人看到或误点 [推测] |
| 渲染被"遮挡节流" | 无窗口，没有遮挡问题 | 有风险：Chrome 的窗口遮挡检测会让被遮挡窗口停止渲染（WebKit 里有类似的实例，见 §2 末尾引用）；要加 `--disable-backgrounding-occluded-windows`、`--disable-renderer-backgrounding` 并实测 [二手/推测] |
| 浏览器外壳 | 都没有（screencast 里都只有页面） | 同左，除非走第 2 节的窗口采集 |
| 扩展 | 支持程度有限 [推测] | 完整 |

**第 1 周选 `--headless=new`。**

---

## 2. 有窗口的 Chrome + 虚拟显示器路线

**CGVirtualDisplay [原文]**：
- DeskPad（Stengo/DeskPad，MIT）的 `DeskPad/CGVirtualDisplayPrivate.h` 我读到了，声明了私有类：`CGVirtualDisplayDescriptor`（name、maxPixelsWide/High、sizeInMillimeters、serialNum、productID、vendorID、queue、terminationHandler）、`CGVirtualDisplaySettings`（modes、hiDPI）、`CGVirtualDisplayMode`（宽、高、刷新率）、`CGVirtualDisplay`（`initWithDescriptor:`、`applySettings:`、`displayID`）。
- DeskPad 的 README 说它"创建一个虚拟显示器并镜像到应用窗口"，"启动等于插上一台显示器"。控制器源码（`Backend/ScreenConfiguration/…`）我没读到（路径猜错，GitHub API 在这个会话里被拒），所以它的创建参数细节没核。
- 最低 macOS 版本：DeskPad 页面没写，我没读到；VoidDisplay（另一个开源例子）写的是 macOS 15.6 以上 [二手]。
- 这个接口是**私有的**：苹果 DTS 在论坛上确认 SDK 头文件里没有它，macOS 26.2 SDK 里仍然没有 [二手，来自搜索摘要]。公开的替代是 DriverKit 驱动扩展，需要苹果批准的 entitlement [二手]。
- 对 PeerDesk 的额外价值：Mac mini 无显示器时，虚拟显示器本来就是解决"没接屏幕时分辨率、登录界面"的办法 [推测]，这件事和本需求无关也值得做，**可以单独立项**。

**ScreenCaptureKit 只采一个窗口 [原文，WWDC22 10155 经搜索摘要]**：独立窗口过滤器会采完整内容，即使被遮挡；窗口最小化则暂停。关于窗口被移出屏幕外的行为，我没找到明确说法 [推测：需实测]。有一个社区报告说，被遮挡窗口里的网页因为自己的遮挡检测而停止渲染（WebKit bug 331092）[二手]，所以 Chrome 要加防节流的参数，见 §1.4。

**`CGEventPostToPid` 对后台 Chrome [二手为主]**：
- Cua 博客（2026-04-23，作者 Francesco Bonacci）：`postToPid` "对除了 Chrome 以外的一切都好用"；Chrome "在渲染进程的 IPC 边界过滤合成事件"，缺少真实 HID 事件携带的遥测信息的点击被当作不可信而静默丢弃；`SLEventPostToPid`（SkyLight 私有接口）能进到 Chromium 页面内容，但作者"不完全明白为什么"；网页内容里的右键会被 Chromium 强制变成左键；键盘用 `postToPid` 就够。
- bridge.surf 博客：作者说 `CGEvent.postToPid` 已经"完全够用"，SkyLight 不稳定；做法是先发一个"primer"激活再点击；后台的 `postToPid` 点击可能被丢弃，因为很多应用先检查窗口是否 key/main；Chrome/Electron 在后台时不暴露完整无障碍树；右键点击问题没有解。
- 两篇博客互相有出入，都不是苹果或 Chromium 的文档；2012 年苹果邮件列表讨论说后台应用能收到鼠标移动和按键，鼠标按下抬起则不行或落到屏幕上"可见的"窗口。**我没找到任何苹果或 Chromium 官方文档保证这条路可用。**
- 几个窗口同时操作：键盘按进程发送理论上互不影响；鼠标按进程发送也不会移动光标。但上述的"激活"把戏会改变前台应用，多人同时用时互相抢前台——**这正是你们要避免的问题**。而且主人的真实鼠标可以随时滑到虚拟显示器上、点进专属窗口 [推测]。

**结论（第 2 节）**：做不到真隔离。能做的最好情况是"大部分时候能用，右键和部分点击不可靠，偶尔抢前台"。**不建议作为第 1 周或主路线。** 它的价值留给"需要完整 Chrome 外壳和扩展"的场景，且要先在 Mac mini 上做一个 1 天的验证（见第 6 节）。

---

## 3. Mac 上跑 Linux 虚拟机路线

- **框架**：Apple Virtualization.framework，Lima 的 `vz` 驱动自 Lima v1.0 起是 macOS 默认驱动，要求 macOS 13 以上，不支持跨架构（arm 上不能跑 intel 来宾）[二手，lima-vm.io 搜索摘要]。UTM 有 QEMU 和 Apple Virtualization 两种后端，OrbStack 是商业软件 [二手]。
- **签名权限**：必须有 `com.apple.security.virtualization` entitlement，苹果文档称其是布尔值，表示应用能否使用 Virtualization 框架 [二手摘要]；用桥接网络要另一个受限 entitlement `com.apple.vm.networking`，NAT 不需要 [二手，论坛回答]。用 Developer ID 签名的普通应用能带 `com.apple.security.virtualization`，但有一个论坛帖说"命令行工具带了 entitlement 仍报缺权限，原因是签名设置问题" [二手]。**需要实测**：我们的 `peerdesk` 二进制能不能直接带这个 entitlement 并公证。
- **启动时间**：一个自己发布的基准（M3 MacBook Pro，Ubuntu 24.04 arm64，4 vCPU、8 GB）：冷启动到 SSH 可用，OrbStack 1.8 s，Lima 4.6 s，UTM（Apple 后端）11.2 s，UTM（QEMU）34.7 s [二手，单一博客，可信度低]。我们的虚拟机可以设计成常驻或休眠恢复，所以启动时间不是关键，重点是资源占用。
- **内存、镜像大小**：没找到可靠数字 [二手：无]。我的估计 [推测]：每台虚拟机固定分配 1.5～2 GB 内存（Chromium 本身 0.5～1 GB）；镜像约 1.5～2 GB（最小 Ubuntu/Debian arm64 加 Chromium 和 PeerDesk Linux 被控端）。Mac mini 16 GB 同时开 3～4 台是现实上限。
- **Chrome 的 Linux arm64 版**：
  - [原文] Google 官方博客（2026-03-12，blog.google/chromium/bringing-chrome-to-arm64-linux-devices）："计划在 2026 年第二季度发布 ARM64 Linux 版 Chrome"，其他发行版也可以从 chrome.com/download 装。
  - [二手] OMG! Ubuntu（2026-07）说 arm64 版已悄悄进了 Google 的官方 Linux 软件源；Habr 称下载页还给 arm64 机器提供 amd64 包。两者矛盾，要自己去 apt 源核实。
  - Chromium 作为开源版本在 arm64 Linux 上早已可用（发行版包、snap）[二手]。Playwright 自带的 Chromium 也有 arm64 Linux 构建 [推测，没验证]。
  - 所以"Google Chrome 没有官方 Linux arm64 版"这句话在 2026-12 **已经过时**（至少 [原文] 官方已承诺并发布时间已过），替代办法是 Chromium。
- **图形性能**：Linux 来宾在 Virtualization.framework 上没有 3D 加速 [推测，印象，没读原文]，所以 Chromium 是软件渲染，PeerDesk 来宾端用软件 H.264（openh264）。几路并发时 CPU 压力大，要实测。
- **网络隔离**：来宾用 NAT，但 NAT 后的来宾**仍然能访问主人的局域网**（经过宿主机转发）[推测]；来宾内要装防火墙（iptables 拒绝私有网段）。这一点比 CDP 路线更可靠：规则在我们完全控制的来宾系统里，即使 Chrome 被攻破也出不去。
- **和"只发两个二进制"冲突吗**：
  - 不冲突的部分：来宾里运行的是 PeerDesk 的 Linux 构建（还是 `peerdesk` 同一个二进制，aarch64-linux 目标），宿主侧的虚拟机管理编进 macOS 的 `peerdesk`。
  - 冲突的部分：需要分发或首次运行时下载一个 1～2 GB 的磁盘镜像和内核。这不算二进制，但产品形态变了，要明确写进文档。
  - 需要一个常驻的"虚拟机管理器"模块（启动、停止、快照、与来宾通讯的 vsock），这是新工作量，我估计 3～4 周（[推测]）。

**结论（第 3 节）**：隔离最好，成本最高，**第 2 阶段做**，不是第 1 周。

---

## 4. 业内怎么做"分享一个浏览器"

| 产品 | 平台和技术 | 画质、延迟 | 可信度 |
|---|---|---|---|
| **Neko**（m1k1o/neko，Apache-2.0） | Docker 里的虚拟浏览器，Go 后端加 Vue 前端，WebRTC 传输；支持 Firefox、Chromium、Chrome、Edge、Brave 等；多人同时进入同一个实例，有"多人控制"功能；也可以接到已有的 X 服务器。Chromium 镜像要 `SYS_ADMIN` 能力和 2 GB 共享内存；Docker Hub 列表里 Chromium 只看到 amd64 | 页面称"用 WebRTC 而不是 WebSocket 上的图片，所以画面流畅"，**没有给延迟数字** | 原文（README）；arm64 和资源要求是 [二手] |
| **Kasm Workspaces** | 容器化流媒体平台，每个会话一个容器；用 KasmVNC（GPL-2.0，**我们不能借代码**），传输 WebSocket 加可选 WebRTC UDP，编码 JPEG/WebP（按 CPU 切换）、无损 QOI（局域网）、WebCodecs 的 H.264/H.265/AV1 | 没给延迟数字 | KasmVNC 页面是 [原文]；Kasm 文档页没读到 |
| **Hyperbeam** | 可嵌入网页的云端"虚拟电脑"，支持 Chromium、Android 模拟器等，多人同步音视频，有 JS 和 Unity SDK 与 REST API | 宣传"最小延迟"，**没有数字**；页面没说传输协议 | [原文] 首页 |
| **Browserless** | 托管的无头浏览器服务，面向抓取、PDF、AI Agent | 与我们的场景（人用浏览器）不同，我没读到它的实时画面方案 | [原文] 文档首页，只是一句话描述 |
| **Cloudflare Browser Isolation（NVR）** | 云端无头 Chromium，在 Skia 层截获绘制命令，序列化压缩加密后发给用户浏览器，用 WebAssembly 里的 Skia 回放；"传绘制命令不是像素" | 官方说"比本地浏览更省带宽""通常比本地浏览更快"，无具体数字 | [原文]（Cloudflare 博客，厂商自述） |

对我们的启示：
- 大家主流做法都是"云端一个 Linux 里的浏览器 + 视频流"（Neko、Kasm、Hyperbeam 的路线），也就是第 3 节的做法搬到 Mac 上。我们的特殊点是主机是用户自己的 Mac。
- NVR 路线（传绘制指令）画质最好、带宽最省，但需要在浏览器引擎里改代码、在客户端嵌入 Skia，工程量远超我们的阶段，**不在考虑范围**，只留作长期参考。
- Neko 是 Apache-2.0，可以参考多人控制的交互设计，借代码需写入 `THIRD_PARTY_NOTICES.md`。KasmVNC 是 GPL-2.0，不能碰。

---

## 5. 安全：拿到链接的人用的是主人的网络和磁盘

### 5.1 本机实测（Linux，Playwright 的 Chromium 153，脚本 `sec.js`）

起了一个本机 HTTP 服务（127.0.0.1:18080，返回 `SECRET-LOCAL`），一个会拒绝一切请求并记录的假代理，一个本地文件 `/tmp/secret.txt`。

| 配置 | 127.0.0.1:18080 | localhost:18080 | 192.168.1.1 | `file:///tmp/secret.txt` |
|---|---|---|---|---|
| A 无代理 | **读到** | **读到** | — | **读到** |
| B `--proxy-server=…` | **读到**（没走代理） | **读到**（没走代理） | 被代理拒绝 | **读到** |
| C B + `--proxy-bypass-list=<-loopback>` | 被代理拒绝 | 被代理拒绝 | 被代理拒绝 | **读到** |
| D CDP `Fetch.enable` 拦截 `file://*` 并 `failRequest` | — | — | — | `ERR_BLOCKED_BY_CLIENT`，**挡住** |

结论 [实测]：
1. 只写 `--proxy-server` 不够，**回环地址默认绕过代理**。这有源码文档依据 [原文：`net/docs/proxy.md`]：隐式规则匹配 localhost 名、链路本地 IP 字面量、未指定 IP；要通过代理访问回环，必须加 `<-loopback>`；用 PAC 脚本时无法关闭隐式绕过。所以**不要用 PAC，用命令行 `--proxy-server` 加 `--proxy-bypass-list=<-loopback>`**。
2. `file://` 不经过代理，要靠 CDP `Fetch` 拦截或企业策略。
3. 在 Linux 的 headless shell 上我试了把 `{"URLBlocklist":["file://*"]}` 放到 `/etc/chromium/policies/managed/`，**没有生效**，仍然读到了文件。可能是这个构建不读这个目录，不能推出 macOS 上的结论，所以企业策略路线在 macOS 上能否生效**我没验证**。

### 5.2 各问题的依据

| 问题 | 做法 | 依据和可信度 |
|---|---|---|
| 禁止 `file://` | CDP `Fetch.enable` 拦截（实测有效）；企业策略 `URLBlocklist` 写 `file://*` | Chromium 策略定义 [原文]：`URLBlocklist` 示例值就含 `file://*`，`supported_on: chrome.*:86-`；"从 92 版起 headless 模式也支持"；**但**同文说它"不适用于页面内 JS 动态加载的 URL（比如 XHR）"，也不阻止页面用 History API 改地址栏；147 版起 `*` 不再匹配 `chrome://`，要显式写 `chrome://*`。所以它只是导航层的限制，不是沙箱。 |
| 禁止访问本机端口和局域网 | `--proxy-server` 指向我们的本地代理 + `--proxy-bypass-list=<-loopback>`，代理拒绝私有、回环、链路本地地址，**对 DNS 解析后的 IP 再判断**（防 DNS 重绑定，不然 `evil.com` 解析到 192.168.x 就绕过了） | 回环行为：[实测] + [原文] proxy.md。DNS 重绑定防御是 [推测]，必须由代理层做解析后判断，**不能只看域名**。 |
| 页面 JS 请求局域网（公网页面 → 内网） | Chrome 142 起有"本地网络访问"权限提示 | [二手]（developer.chrome.com 博客）：对来自公网页面的 fetch/子资源/子框架导航触发；**不拦截用户在地址栏直接输入内网地址**，所以仍要代理 |
| WebRTC 泄露/直连 | 启动参数 `--force-webrtc-ip-handling-policy=disable_non_proxied_udp`；同名企业策略 `WebRtcIPHandling` | [二手]：搜索结果说该模式下 WebRTC 在代理不支持 UDP 时只用 TCP，且可能让大部分 WebRTC 通话不可用；有 Mozilla 讨论质疑 Chrome 实现是否完整，**没有定论**。企业策略 `WebRtcIPHandling` 的 yaml 在我尝试的路径里 404，没读到原文。`WebRtcLocalIpsAllowedUrls` 是 [原文]：不在列表里的站点本地 IP 用 mDNS 主机名隐藏。 |
| 限制下载目录 | CDP `Browser.setDownloadBehavior`（[实测] 接口可调）指定 `downloadPath`；企业策略 `DownloadDirectory` | `DownloadDirectory` [原文]：设置后 Chrome 无论用户设置如何都下载到该目录，`chrome.*:11-`。`DownloadRestrictions` [原文] 只控制 Safe Browsing 的拦截级别。 |
| 禁止选文件对话框读取主人的文件 | `Page.setInterceptFileChooserDialog`（见 §1.3）；企业策略 `AllowFileSelectionDialogs`=false | 策略 [原文]：设为 false 时，上传文件、保存链接等会弹提示并当作用户点了取消；`chrome.*:12-` |
| 其他 scheme | CDP `Fetch` 或 `Target` 层拦截 `chrome://`、`chrome-untrusted://`、`devtools://`、`view-source:`、`filesystem:`；`chrome://downloads`、`chrome://settings` 能列出和打开主人下载目录里的东西，必须挡 | [推测]，建议"允许名单"（只放 http/https）而不是黑名单 |
| 命令行代理和企业策略冲突 | 如果设了企业策略 `ProxySettings`，命令行里所有代理选项都被忽略 | [原文] `ProxySettings.yaml`："设置后 Chrome 忽略命令行里指定的所有代理相关选项" |

### 5.3 企业策略按 bundle id 分开管理，可行吗

- macOS 上 Chrome 的策略放在 `com.google.Chrome` 这个偏好域，Chromium 是 `org.chromium.Chromium`（[二手]：chromium.org 管理员文档里扩展策略用 `org.chromium.Chromium.extensions.[扩展ID]`；Google 快速指南说用示例 plist 复制 `com.google.Chrome.plist` 改）。
- Chrome for Testing 的 bundle id 我只找到论坛一个回复说是 `com.google.chrome.for.testing`（[二手，2025-09，非官方]，**需要装一份看 Info.plist 确认**）。
- 如果这些确实是不同的偏好域，那么给"专属 Chrome 用的构建"写策略不会影响主人自己的 `com.google.Chrome`。这个推论 [推测]，**没实测**。
- 麻烦：[二手] 论坛帖说 macOS 15.6 上用 `defaults` 写的值被显示成"推荐"而非"强制"，`mcxrefresh` 报错；强制策略要放在 `/Library/Managed Preferences/…` 需要 root 或 MDM。用户的 Mac mini 上让一个开源软件去写这个目录是高权限操作，不适合"粘贴即用"的产品流程。
- Chrome for Testing 缺少哪些 Google 专有功能（账号同步、更新、部分编解码器）我没核实 [推测：它不自动更新，不能保证登录同步]；主人要"登录状态保留"主要是网站 cookie，不依赖 Chrome 同步，应当没问题，但需要实测。
- 另外，分发 Chrome 本体有授权问题，建议只用主人本机已有的 Chrome 或首次运行时下载官方的 Chrome for Testing，**不要打进我们的安装包** [推测]。

**结论**：第 1 周**不依赖企业策略**，用代码层的三件套（代理 + `<-loopback>`、CDP `Fetch` 拦截、`setDownloadBehavior`）；企业策略作为加固，等 macOS 实测过再加。

---

## 6. 结论和建议

### 6.1 三条路线对比

| | A. CDP + headless=new | B. 窗口 + 虚拟显示器 + `CGEventPostToPid` | C. Mac 上 Linux 虚拟机 |
|---|---|---|---|
| 隔离（互不干扰，不干扰主人） | **进程级，输入不走全局焦点，真隔离** | 做不到真隔离（全局光标、Chrome 过滤合成事件） | **最强**（独立系统、独立网络栈） |
| 第 1 周可交付 | **能** | 不能（要先验证私有接口） | 不能 |
| 画面 | jpeg 逐帧，量大，要节流 | 现有 ScreenCaptureKit + H.264 管线，画质好 | 来宾软件编码，画质中，CPU 压力 |
| 浏览器外壳 | 自己画（工作量中） | 窗口里有完整外壳 | 完整外壳（来宾桌面里） |
| 复用现有代码 | 取帧和输入是新代码，传输层复用 | 采集、编码、输入大部分复用 | 来宾里 Linux 被控端全复用，新增虚拟机管理 |
| 主要风险 | 外壳覆盖不全；Cmd 快捷键、下拉框、输入法要实测；jpeg 码率高 | 私有接口随系统升级失效；点击不可靠；抢前台 | 签名权限、1～2 GB 镜像、几路并发时 CPU；新增工作量大 |
| 和"两个二进制"约定 | 不冲突 | 不冲突 | 要分发镜像，形态变化 |

### 6.2 建议的节奏

**第 1 周（交付 A 的最小闭环）**，按项目约定"闭环优先"，每一步都接进真实链路：
1. 被控端新增"专属 Chrome 管理器"：启动 `Chrome --headless=new --remote-debugging-pipe --user-data-dir=<专属目录> --proxy-server=… --proxy-bypass-list=<-loopback> --force-webrtc-ip-handling-policy=disable_non_proxied_udp`，Rust 里写一个最小 CDP 客户端（管道上的 JSON 消息）。
2. 取帧：`Page.startScreencast`（jpeg，`maxFramesInFlight` 由我们的码率控制决定何时 ack，开 `sendLastFrame`），帧塞进现有传输层；静止时 `captureScreenshot`/png 补清晰。
3. 输入：鼠标、滚轮、键盘（含 `commands` 处理 Cmd+C/V/A/X/Z）、`insertText` 粘贴。
4. 外壳的最小集：标签栏（Target 事件）、地址栏（只放 http/https）、前进后退刷新、JS 对话框。
5. 安全三件套：本地代理（拒绝私有地址，解析后判断）、`Fetch` 拦截非 http/https、`setDownloadBehavior` 到专属目录；权限默认全拒。
6. 链接和会话：每个专属 Chrome 一条"只能访问这个会话"的链接，客户端粘贴即用。
7. e2e：用本机 Linux 的 Chromium 在 Xvfb 之外也能跑（无头），把第 1 节的"输入到出帧延迟"做成门槛，只升不降。

**第 1 周不做**：文件上传、扩展 UI、原生右键菜单、`<select>` 弹层的完整处理（先看实测结果）、企业策略、H.264 转码、虚拟机。

**第 2～3 周**：H.264 转码或 tab capture 研究、上传下载通道、右键菜单与 `<select>` 的客户端实现、输入法、macOS 上的 CPU/并发实测。
**第 3～6 周**：虚拟机路线 C 做高隔离档；同时可以单独做虚拟显示器（为无显示器 Mac mini 解决分辨率和登录界面）。
**路线 B**：先在 Mac mini 上花 1 天做验证实验（见 6.3），结果好再考虑，否则放弃。

### 6.3 第 1 周内在 Mac mini 上必须先验证的事项

1. 复测第 1 节的帧率、字节、延迟、CPU（同样的脚本，Mac 上无需改）。
2. Cmd+C/V、输入法、`<select>`、右键菜单、拖拽在真 Chrome（`--headless=new`）里的表现。
3. `--headless=new` 在 macOS 上是否出现 Dock 图标、抢焦点、需要屏幕录制权限（CDP 不应该需要）。
4. Chrome for Testing 的 bundle id、能否保留登录态；主人的 `com.google.Chrome` 策略互不影响。
5. 路线 B 的 1 天实验：用 DeskPad 的接口建虚拟显示器，开一个 Chrome 窗口，用 `CGEventPostToPid` 对后台 Chrome 发点击、右键、键盘，同时手动操作前台，记录丢包率和抢焦点情况。

### 6.4 与产品标准的对照（项目约定"对标 Parsec、ToDesk，差距写明"）

- 这是浏览器分享，不是整机远程桌面，没有可对标的 Parsec/ToDesk 功能，最近的是 Neko、Kasm、Hyperbeam（它们跑在云端 Linux，不涉及主人自己的 Mac）。
- 我们的差距：逐帧 jpeg 在带宽上差于视频流（Neko 的 WebRTC 视频）。弥补办法是第 2 周转 H.264。
- 失败要诚实：例如 macOS 屏幕权限或 Chrome 启动失败，要给出原因和办法，不静默降级（比如不要悄悄退回"共享整个桌面"）。

---

## 附：复现

脚本都在 `/tmp/claude-0/-home-user-peerdesk/a4149fae-328b-5bde-8281-bf0aeca8fdf1/scratchpad/bench/`：
- `bench.js <质量> <输出目录>`：画面、帧率、字节，并保存每一帧 jpeg 与 `meta.json`。
- `analyze.py <输出目录>`：解码帧里的灰度方块算输入到出帧延迟（`python3 -I analyze.py out80`）。
- `cpu.js`：`captureScreenshot` 对比、CPU 粗测、不 ack、`everyNthFrame`、png screencast、几个 CDP 接口是否可调。
- `sec.js`：第 5.1 节的代理、回环、`file://` 实验。`pol.js`：Linux 上企业策略尝试（未生效）。
- 策略和协议原文副本：`/tmp/claude-0/-home-user-peerdesk/a4149fae-328b-5bde-8281-bf0aeca8fdf1/scratchpad/s-chrome/`（`Page.pdl` 即 `pdl.txt`，`URLBlocklist.yaml` 等）。

**测量的局限**：每个场景只跑了一次，没有多种子；测试页偏重；延迟不含网络和客户端；CPU 精度到秒；全部是 Linux 无头 shell 的数。仅作定性参考，不能当门槛。

## 出处清单

- Page 域协议：<https://github.com/ChromeDevTools/devtools-protocol/blob/master/pdl/domains/Page.pdl>（[原文]，已下载读）
- Chromium 策略定义：`components/policy/resources/templates/policy_definitions/Miscellaneous/{URLBlocklist,URLAllowlist,WebRtcLocalIpsAllowedUrls,DownloadDirectory,DownloadRestrictions,AllowFileSelectionDialogs,ProxySettings}.yaml`（[原文]）
- Chromium 代理文档：<https://raw.githubusercontent.com/chromium/chromium/main/net/docs/proxy.md>（[原文]）
- Chrome 136 远程调试变更：<https://developer.chrome.com/blog/remote-debugging-port>（[二手]，仅读到搜索摘要）
- 本地网络访问：<https://developer.chrome.com/blog/local-network-access>（[二手]，摘要）
- DeskPad：<https://github.com/Stengo/DeskPad>（README 和 `CGVirtualDisplayPrivate.h` 已读）
- Cua 博客：<https://cua.ai/blog/inside-macos-window-internals>（[二手]）；bridge.surf：<https://bridge.surf/blog/macos-can-support-two-cursors-at-the-same-time>（[二手]）
- Apple 邮件列表 2012：<https://lists.apple.com/archives/accessibility-dev/2012/Mar/msg00014.html>（[二手]，仅见标题和摘要）
- ScreenCaptureKit：WWDC22 10155（[二手]，摘要）；WebKit bug 331092（[二手]）
- Chrome arm64 Linux：<https://blog.google/chromium/bringing-chrome-to-arm64-linux-devices/>（[原文]）；<https://www.omgubuntu.co.uk/2026/07/chrome-arm64-linux-available>（[二手]）
- Lima vz、UTM、OrbStack 基准：<https://dev.to/michael_sun_18a5c4c96768d/utm-vs-orbstack-vs-lima-macos-vm-real-cold-start-disk-io-and-memory-numbers-on-m3-macbook-pro-4j6d>（[二手]，单一来源）
- Neko：<https://github.com/m1k1o/neko>（[原文] README）；KasmVNC：<https://github.com/kasmtech/KasmVNC>（[原文] README）；Hyperbeam：<https://hyperbeam.com/>（[原文]）；Cloudflare NVR：<https://blog.cloudflare.com/cloudflare-and-remote-browser-isolation/>（[原文]，厂商自述）
- Chrome for Testing bundle id：Chromium Extensions 论坛帖（[二手]，未核实）
