# 单窗口 / 单应用 / 无缝（Coherence 式）远程：调研（2026-12-05）

说明：每条结论后附来源。"未查到"表示本次检索没有找到证据，不等于产品没有该功能。凡标"（二手）"的是论坛或博客转述，不是官方文档。部分页面只拿到搜索摘要或转述，已注明。

## 1. 谁有这个功能、提供什么

### 1.1 Microsoft RemoteApp / RAIL（企业级主流做法）
- RAIL（Remote Applications Integrated Locally）把远端应用显示成本地应用。客户端为服务器上每个窗口和通知图标各建一个本地窗口或图标，外观一致；本地输入由客户端捕获并重定向到服务器，显示更新由服务器捕获并回传。RAIL 在 RDP 能力协商里是可选项。
  来源：https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdperp/485e6f6d-2401-4a9c-9330-46454f0c5aba
- RAIL 的做法是"窗口元数据与像素分开传"：
  - 服务器用"窗口信息订单"（Windowing Alternate Secondary Drawing Order）描述每个窗口的几何和状态，客户端收到带 NEW 标志的订单就新建本地 RAIL 窗口；找不到对应窗口的更新订单会被忽略。窗口矩形只含可见区域，不含透明的缩放热区。
  - 客户端到服务器走虚拟通道：客户端信息、系统参数、启动程序等 RAIL 命令。
  - 非键鼠类的交互（右键任务栏图标、最小化全部等）作为 RAIL 虚拟通道消息发送，不走普通输入通道。
  来源：同上；订单细节见 https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdperp/137d998c-a927-475a-8ea1-f0c662b89815 （搜索摘要，未完整读原文）
- 本地移动/缩放：服务器发现窗口开始移动，发 Min/Max Info 和 Move/Size Start；客户端若声明支持，就注入鼠标按下，让本地窗口管理器完成拖动，期间键鼠不再转发服务器；结束后客户端发 Client Window Move，服务器回 Move/Size End。设计目的是省带宽。
  来源：https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdperp/348a2e91-3ea5-415d-ad67-348d96c3f1bd
- Azure Virtual Desktop 把 RemoteApp 作为产品能力：应用必须已装在会话主机上，应用组里按应用发布，用户在支持的 Remote Desktop 客户端里看到的是单个应用而不是整桌面。
  来源：https://learn.microsoft.com/en-us/azure/virtual-desktop/publish-applications-stream-remoteapp
- Windows App（Mac）发布说明显示 Mac 端的 RemoteApp 是逐步补出来的：11.1.5（2025-04-25）才加入从 Window 菜单和 Dock 图标切换远程应用，并修了远程应用与本地窗口的 z 序问题；11.1.8（2025-06-17）修了本地窗口与 RemoteApp 之间切换焦点失败；11.1.4 加 Retina 支持；11.2.3 修了点本地菜单栏命令时远端开始菜单意外弹出。
  来源：https://learn.microsoft.com/windows-app/whats-new

### 1.2 WSLg（Linux GUI 应用 -> Windows）
- 核心是 Weston 合成器，扩展了 libweston 的 RDP 后端，用 FreeRDP 与宿主 RDP 客户端通信，走 RAIL（像素经 RDP 传输复制）；VAIL 则用宿主与虚拟机共享内存省掉像素复制。每个 Linux 窗口作为独立窗口远程。
  来源：https://devblogs.microsoft.com/commandline/wslg-architecture ；上游合并请求 https://gitlab.freedesktop.org/wayland/weston/-/merge_requests/1667
- 已公开的限制：窗口移动/缩放在服务端发生，不如原生流畅，也不能吸附到显示器边缘或自定义吸附区；剪贴板支持文本、HTML、位图，不支持拖放；v1 里 GPU 渲染帧要经系统内存。DPI 优先用 Wayland 的缩放，不支持的比例退回 RDP 客户端缩放。
  来源：同上（WebFetch 摘要，原文未逐段核对）

### 1.3 Citrix Virtual Apps（seamless）
- 官方文档：technology 让应用看起来像在本机运行，同时隐藏托管应用的 Windows Server 桌面；支持 Windows 和 Linux VDA；HDX 负责体验。2212 起 seamless 会话对启动项的处理接近桌面会话。CTX101644 的注册表 seamless 开关在 CVAD 2402 LTSR 之后多数已不需要。
  来源：https://docs.citrix.com/en-us/citrix-virtual-apps-desktops/seamless.html （只拿到搜索摘要，正文未读到）；https://support.citrix.com/external/article/CTX101644/seamless-configuration-settings.html
- 目录里有"窗口拖动""透明窗口""系统托盘图标重定向"等专题，说明这些都是 seamless 的独立工程项。同上（仅看到目录）。

### 1.4 VMware Horizon 已发布应用 / Fusion Unity
- Horizon Client for Mac 支持来自 RDSH 的已发布应用。来源：搜索结果（二手），https://docs.vmware.com/en/VMware-Horizon-Client-for-Mac/2203/rn/vmware-horizon-client-for-mac-2203-release-notes/index.html
- Fusion 的 Unity 视图曾把虚拟机窗口隐藏、让 Windows 应用出现在 Mac 桌面。Fusion 13.6（2024-09-03）发布说明称 Unity 已达生命周期终点并被移除（本次通过搜索摘要得到，原文页面未单独打开）。社区版主称原因是 Unity 靠"非标准的 Windows 内部手法"实现（二手，来自 VMware 网络研讨会转述）。
  来源：https://docs.vmware.com/en/VMware-Fusion/13.6/rn/vmware-fusion-136-release-notes/index.html ；https://talk.tidbits.com/t/vmware-fusion-13-6/28870 ；https://heise.de/-9860230
- 启示：靠 guest 内部私有手法的无缝模式维护成本高，大厂也砍过。

### 1.5 Parallels Coherence / RAS
- Coherence：Windows 应用像 Mac 原生应用，可从 Dock 启动；隐藏大部分 Parallels 控件、Windows 开始按钮和桌面；需要在虚拟机里装 Parallels Tools；Linux 虚拟机已不再支持；Windows 屏保被禁用。
  来源：https://kb.parallels.com/en/4670
- Parallels RAS 已发布应用：未查到可用页面，本次未覆盖。

### 1.6 Xpra（X11 逐窗口转发，开源）
- seamless 模式：每个远程应用窗口是本地桌面上的独立窗口，移动、缩放、最小化由本地窗口管理器处理，不受网络延迟影响；断开后应用保留在服务器，可重新 attach。
  来源：https://github.com/Xpra-org/xpra/blob/master/docs/Usage/Seamless.md
- 限制：seamless 服务器不支持 macOS/Windows 服务端，只有 shadow 模式；Wayland 后端是实验性的；"只 shadow 选定应用/窗口来近似 seamless"被文档标为不可靠，指向 issue #3476。同上。
- 逐窗口编码：引擎按窗口特征、网络、用户偏好、客户端/服务端能力和算力为每个窗口选编码；检测到视频区域时对该区域切视频编码（vpx/x264/nvenc）；有损区域停止变化后做无损自动刷新（默认最小延迟 0.15 秒，大窗口/低带宽时延长）。
  来源：https://github.com/Xpra-org/xpra/blob/master/docs/Usage/Encodings.md 。旧版源码里还有滚动编码、窗口级视频子区域的开关：https://genomics-lab.fleming.gr/fleming/reczko/protein/utils/xpra-2.4/xpra/server/window/window_video_source.py （2.4 版，较旧）
- 与 PeerDesk 的"静止后马上补清晰"原则同构。

### 1.7 Waypipe / X11 转发
- Waypipe 是 Wayland 的逐应用代理：转发 Wayland 消息，序列化共享内存缓冲区的变化，远程应用窗口出现在本地合成器；用法 `waypipe ssh user@host app`；GPU 缓冲转发可用 `--no-gpu` 关掉；Red Hat 文档说该流程不适用于传统 X11 应用。
  来源：https://man.archlinux.org/man/waypipe.1.en ；https://docs.redhat.com/en/documentation/red_hat_enterprise_linux/9/html/getting_started_with_the_gnome_desktop_environment/remotely-accessing-an-individual-application-wayland_getting-started-with-the-gnome-desktop-environment
- 本质：这类方案能做到逐窗口，是因为 Linux 的显示协议本来就以"窗口/表面"为单位，应用直接把表面交给代理；Windows/macOS 没有这个层，只能靠截屏 API 或 RDP 服务端的窗口钩子。（这是我的推论，不是来源原话。）

### 1.8 Apache Guacamole RemoteApp
- 手册：remote-app 参数可让应用"只有这个应用对用户可见"，前提是服务器启用并配置了 RemoteApp；名称要写成 `||notepad` 的形式；另有 remote-app-dir、remote-app-args。
  来源：https://guacamole.apache.org/doc/gug/configuring-guacamole.html
- Jira 上的已知问题（搜索摘要）：GUACAMOLE-1951（想复用已有会话启动应用，现状是每个应用新开一次 RDP 连接，未解决）；GUACAMOLE-1076（重连后重复启动应用）；GUACAMOLE-978（Server 2016 上 RemoteApp 2-3 分钟后断）。
  来源：https://issues.apache.org/jira/browse/GUACAMOLE-1951 ；https://jira.apache.org/jira/browse/GUACAMOLE-1076 ；https://issues.apache.org/jira/browse/GUACAMOLE-978
- 注意：Guacamole 是把 RemoteApp 画面渲染进浏览器的一块画布，不是本地多窗口。

### 1.9 winapps / WinBoat
- winapps-org/winapps：Windows 跑在 Docker/Podman/libvirt 的虚拟机里，用 FreeRDP 的 RemoteApp 把每个 Windows 应用显示为 Linux 桌面上的独立窗口，并创建 Linux 快捷方式；要求 FreeRDP 3+；GitHub 16.2k stars、536 forks（抓取时）。已知限制：内核级反作弊游戏不支持；`/multimon` 可能黑屏；新装应用要重跑 `--add-apps`；Flatpak 版 FreeRDP 有沙盒问题。
  来源：https://github.com/winapps-org/winapps
- WinBoat：Electron 应用，容器化加 FreeRDP + RemoteApp。来源：https://dev.to/githubopensource/winboat-bringing-seamless-native-windows-apps-to-your-linux-desktop-npc ；评述 https://www.theregister.com/2026/02/14/winapps_and_winboat/ （二手）
- 这两个的热度本身就是需求证据：Linux 用户愿意为"在本机桌面上用单个 Windows 应用"搭整套虚拟机。

### 1.10 消费级远程桌面工具（是否有"只控一个窗口/应用"）
| 产品 | 结论 | 来源 |
|---|---|---|
| TeamViewer | 浏览器屏幕共享流程里有"Window"选项，可只共享一个应用；社区帖子称早期 Mac 端只有整屏选项（旧帖，可能已变）；有用户问"远程访问时限制只能控制一个应用"，该帖没找到答复；有人给的变通是只开一个显示器 | https://www.teamviewer.com/pl/global/support/knowledge-base/teamviewer-remote/remote-control/start-a-screen-sharing-session-via-browser/ ；https://community.teamviewer.com/English/discussion/103052/teamviewer-v15-remote-access-restrict-control-to-only-one-application ；https://community.teamviewer.com/English/discussion/68063/screen-share-application-selected-but-full-screen-shown-instead （均为搜索摘要，帖子正文取不到） |
| AnyDesk | 未查到单窗口功能；多显示器可每屏一个窗口，是按屏幕不是按应用 | https://anydesk.com/en/features/multi-monitor |
| Splashtop | 未查到按应用共享；只有选显示器和"所有显示器一个窗口" | https://www.splashtop.com/features/multi-monitor-remote-desktop |
| RustDesk | 无单窗口功能；有"每个显示器单独窗口"选项（见第 3 节） | 见第 3 节 |
| Parsec | 无单窗口。"Approved Apps"（仅 Windows）限制来宾只能在白名单应用为前台窗口时操作，但文档明说白名单应用在前台时"显示整个屏幕" | https://support.parsec.app/hc/en-us/articles/32381776666388-Configure-Approved-Apps ；https://support.parsec.app/hc/en-us/articles/32381199341716-Parsec-App-for-Windows |
| Chrome Remote Desktop | 未查到单窗口功能或请求 | - |
| ToDesk | 未查到"只共享单窗口"；有扩展屏、隐私屏 | https://apps.apple.com/cn/app/todesk/id1519407428 |
| 向日葵 | 未查到；多屏有"合屏/分屏"两种模式，是按屏幕 | https://oray.com/news/13142.html |
| Jump Desktop | 有人提需求"Share only window from a single app"：希望 Mac 上某个应用的窗口远程后像在本机运行一样（页面 403，仅见搜索摘要） | https://support.jumpdesktop.com/hc/en-us/community/posts/360061662872-Feature-request-Share-only-window-from-a-single-app |
| UltraVNC | 有"Single Window Sharing"选项（搜索摘要） | https://forum.uvnc.com/viewtopic.php?p=94694 |
| Sunshine/Moonlight | 有"应用"概念（启动应用），但串流的是显示器；未查到单窗口捕获请求 | https://github.com/abusse/Sunshine （搜索摘要） |
- 结论：除企业 VDI（RDP/ICA/Horizon）和 Linux/开源方案外，主流消费级远控产品基本不做"无缝多窗口"；做到的最多是屏幕共享式的"选一个窗口给对方看"。这是本次检索的结果，不是对所有产品的穷尽核实。

### 1.11 屏幕共享类（简述，说明逐窗口捕获在业界常见）
- Zoom/Teams 的"共享应用/窗口"、Chrome getDisplayMedia 的窗口选项，都是用系统逐窗口捕获 API（Windows.Graphics.Capture、ScreenCaptureKit 等）。Zoom 开发者论坛有人问"能否只共享正在运行应用的一个窗口"，答复是桌面客户端可以共享指定应用或屏幕一部分。来源：https://devforum.zoom.us/t/any-way-to-share-just-one-window-of-a-running-application/34710 （搜索摘要）
- 这是单向观看，不涉及输入、弹出菜单、本地窗口重建。

## 2. 它们怎么实现

### 2.1 窗口跟踪（RAIL 的做法，可对照）
- 服务器侧（RDP 服务端有系统级钩子）：窗口创建/变化/销毁以窗口订单增量发给客户端，字段按 FieldsPresentFlags 选择性出现（样式、位置、客户区偏移、可见区域等）。客户端对每个服务器窗口建一个本地窗口。来源：MS-RDPERP 窗口订单页，见 1.1。
- 弹出菜单、下拉、对话框在服务器上是独立顶层窗口，因此也走同样的"新窗口"订单，客户端把它们当独立本地窗口建出来；这正是它们出问题最多的地方（见第 4 节）。（依据：RAIL 对每个服务器窗口建一个本地窗口，见 1.1；"菜单是顶层窗口"是 Windows 的常识，未单独找到来源。）
- 本地移动/缩放交给本地窗口管理器，见 1.1。
- 窗口焦点、任务栏图标交互、通知图标、系统参数同步，都是 RAIL 专门的虚拟通道消息，见 1.1。

### 2.2 逐窗口 vs 整面视频
- RDP RAIL：每个窗口单独的图形更新，客户端把窗口内容画进对应的本地窗口（RDP 本身不是视频流，是图形命令/位图，也可用 RemoteFX/H.264 的 AVC 模式）。
- Xpra：逐窗口独立编码，窗口内自动检测视频区域、静止后无损补画，见 1.6。
- WSLg：Weston 逐窗口发送像素，见 1.2。
- 本次未找到"整桌面视频流 + 客户端按窗口矩形裁剪成多窗口"的公开产品实现，不能说有无先例。

### 2.3 系统捕获 API（PeerDesk 自己做时的底层）
macOS ScreenCaptureKit（来源：WWDC22 10155 https://developer.apple.com/videos/play/wwdc2022/10155/ ，下面引号为文稿原文）：
- `SCContentFilter(desktopIndependentWindow:)` 只抓一个窗口。"No child, pop-up, or other windows from Safari will be included."
- 被遮挡或部分遮挡时，输出仍是完整窗口内容；窗口完全在屏幕外或移到其他显示器也一样。
- 最小化时流暂停，恢复后继续。
- 想自动带上子窗口/弹出窗口：用 `SCContentFilter(display:including: [应用], exceptingWindows:)`，该应用新建窗口、子窗口、弹出窗口会自动进入输出；单独 include 某些窗口时，新窗口、弹出窗口不会出现。
- 开发者论坛反映：desktopIndependentWindow 只接受一个窗口；枚举 SCWindow 会得到很多空白/非用户可见窗口，需要自行过滤（搜索摘要）。https://developer.apple.com/forums/thread/733619 ；https://developer.apple.com/forums/thread/756134
- 注意：display+including-app 方式输出的仍是整个显示器大小的画面，其他应用区域不含内容（这点是我根据 API 语义的推断，未找到原文，需实测）。

Windows.Graphics.Capture：
- `IGraphicsCaptureItemInterop::CreateForWindow(HWND)` 针对单个窗口，最低 Windows 10 1903（Build 18362）。来源：https://learn.microsoft.com/en-us/windows/win32/api/windows.graphics.capture.interop/nf-windows-graphics-capture-interop-igraphicscaptureiteminterop-createforwindow
- 官方文档说明：系统在被捕获项周围画黄色边框（有选择器的用户同意流程）。来源：https://learn.microsoft.com/en-us/windows/apps/develop/media-authoring-processing/screen-capture 。（黄边是否可去掉、哪些 Windows 版本可去掉，本次没有取到原文，需实测。）
- 帧池表面大小固定，窗口大于表面会被裁剪、小于则其余是未定义数据，要用 ContentSize 取子矩形；窗口大小变化要 Recreate 帧池。同上。
- 对 Alt+Tab 里不出现的窗口 CreateForWindow 可能返回 E_INVALIDARG（Stack Overflow 回答，非官方）：https://kaweah.freedombox.rocks/kiwix/content/stackoverflow.com_en_all_2023-11/questions/74347529/is-it-possible-to-create-and-capture-totally-invisible-hidden-window-using-win
- 最小化窗口、被遮挡窗口、子弹出窗口在 WGC 下的行为：本次没找到官方说明，OBS 的 winrt-capture 对最小化窗口有特殊处理（https://sources.debian.org/src/obs-studio/32.0.4%2Bds1-1/libobs-winrt/winrt-capture.cpp ，只从搜索摘要得知，未读源码）。需要在目标 Windows 版本上实测。
- 受保护内容：`SetWindowDisplayAffinity` 的 WDA_EXCLUDEFROMCAPTURE（Win10 2004+）会让窗口在捕获里被排除或变黑（早于 2004 等同 WDA_MONITOR，黑块）。来源：https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-setwindowdisplayaffinity ；https://blogs.windows.com/windowsdeveloper/2019/09/16/new-ways-to-do-screen-capture/
- 硬件 DRM 视频（Widevine L1、PlayReady SL3000）在捕获里是黑帧（二手分析）：https://www.ioactive.com/the-drm-flag-that-isnt-drm/

### 2.4 本地窗口创建与跨系统体验
- RAIL 客户端为每个远程窗口创建本地窗口，并同步图标/标题（见 1.1）；Windows App for Mac 做成 Dock 和 Window 菜单可切换，并处理 Option+Tab 切换器（1.1）。
- Mac 菜单栏、Windows 任务栏：Parallels Coherence 把 Windows 应用放进 Mac Dock，隐藏 Windows 开始菜单和桌面（1.5）；WSLg 在 Windows 任务栏显示 Linux 窗口（1.2）。Mac 应用的全局菜单栏与 Windows 应用窗口内菜单栏的映射，本次没有找到公开设计说明。
- 剪贴板：RAIL 复用 RDP 剪贴板通道；WSLg 支持文本/HTML/位图，不支持拖放（1.2）。

## 3. 需求证据

仅限本次查到、能看到数字的：
- RustDesk 讨论 #12382「Break out single remote apps into their own windows in the client」（2025-07-23，10 票，0 回复，无维护者回应）：用户每天用 RustDesk 工作，建了固定大小的虚拟显示器，把一个应用全屏放上去再单独开一个 RustDesk 窗口，说"90% 了"，但不能不用专用虚拟显示器就裁出窗口内容；明确提 VMware 式的"选远端应用/窗口，在本地开一个同标题、同图标、同尺寸的窗口"。https://github.com/rustdesk/rustdesk/discussions/12382
- RustDesk 讨论 #11420（Wayland 多显示器显示成一块屏）下，beartronix 在 2026-08-10 写"我更希望只共享一个窗口"（1 票）；维护者答复多屏选择的限制来自 xdg-desktop-portal。https://github.com/rustdesk/rustdesk/discussions/11420
- RustDesk 另有 #13468（KDE Wayland 选屏）等，是按显示器不是按窗口，不算单窗口需求。
- Jump Desktop 社区帖「Share only window from a single app」（Mac 单应用窗口远程后像本机运行；页面 403，未取到票数和日期）。
- 消费级产品里"限制只能控一个应用"：TeamViewer 社区有人在 v15 提问（无答复可见）。
- Parsec：Approved Apps 说明白名单只限输入，不限显示（官方文档），说明"限定到某些应用"有需求，官方做法是限制输入而非画面。
- 间接需求：winapps 16.2k stars；Windows App 对 Mac 端 RemoteApp 的持续修复；Guacamole 有多个 RemoteApp 的 Jira。
- 没查到：AnyDesk、Chrome Remote Desktop、Parsec、ToDesk、向日葵的单窗口功能请求（可能是检索工具限制，没有访问这些厂商的反馈论坛或 Reddit 全文）。
- 用例（来自上述请求原文与我的归纳，注明哪些是原文）：
  - 原文：只在本机桌面上用一个应用，不想被整个远端屏幕占满（#12382）；不用虚拟显示器（#12382）。
  - 我的归纳，未找到来源直接支持：隐私（不暴露整个桌面）、带宽、盯住长时间运行的任务/Agent 窗口、在 Mac 上用一个 Windows 应用。其中"隐私"与 RemoteApp 的定位一致（Guacamole 手册："只有这个应用对用户可见"）。

## 4. 实现者报告的坑

- 弹出菜单/右键菜单：Mac 版 RD 客户端的 RemoteApp 右键菜单闪一下就消失，菜单渲染在主窗口后面，但点击位置仍有效；Windows 客户端正常，完整桌面 RDP 也正常；多版本（10.8.4 到 10.9.3）复现；变通是在组策略里关闭 RemoteApp 的 RemoteFX，但会明显降低性能和画质；帖子状态 New，无官方回复。https://techcommunity.microsoft.com/idea/azurevirtualdesktop/remoteapp-macos-rd-client-not-rendering-context-menus-works-on-windows-rd-client/3905210
- 弹出窗口不显示：微软支持文章称 Windows 7/2008 R2 下，窗口以 WS_VISIBLE 创建但没有调用 ShowWindow，就不显示（例如日历下拉）。https://support.microsoft.com/pt-pt/topic/some-pop-up-windows-of-a-remote-desktop-services-terminal-services-remoteapp-application-might-be-hidden-in-windows-7-or-in-windows-server-2008-r2-c77f2607-095a-3e44-6cae-6bdd720f9b6f （搜索摘要，正文未读）
- FreeRDP 也复现过菜单/下拉在重连后不出现（2017 年旧版本，Mozilla bug 1406049，状态未确认）：https://bugzilla.mozilla.org/show_bug.cgi?id=1406049
- 窗口跑到屏幕外无法访问（Microsoft Q&A）：https://learn.microsoft.com/en-us/answers/questions/2193875/window-inaccessible-off-screen-in-remote-app
- z 序与焦点：Windows App for Mac 要到 11.1.5 才修 RemoteApp 与本地窗口的 z 序问题，11.1.8 修焦点切换，2026-04 还在修 SAP 消息框失焦消失（1.1 来源）。
- 多显示器：winapps 的 `/multimon` 可能黑屏（1.9）；Windows App 2026-09 还在修多显示器下 RemoteApp 的安全桌面窗口空白（1.1）。
- 移动/缩放体验：WSLg 服务端处理，不够顺，不能吸附（1.2）；RAIL 为此设计了本地移动/缩放（1.1）。
- DPI：Windows App for Mac 2025-03 才加 RemoteApp Retina 支持（1.1）；WSLg 的缩放策略见 1.2。
- 重复启动/重连：Guacamole 重连后重复启动应用（1.8）。
- 非预期的第二个应用：Office 点"查看账户"时，把未发布的 Edge 当成额外 RemoteApp 启动（论坛帖，用户认为从安全角度不应允许）。https://techcommunity.microsoft.com/discussions/azurevirtualdesktopforum/office-and-potentially-other-apps-can-launch-other-apps-like-a-browser/1479161
- 安全：BeyondTrust 社区的结论是，浏览器类 RemoteApp 需要禁掉 file:// 和文件选择对话框来防逃逸，更稳的做法是配合权限最小化和其他安全软件；Citrix 的 shell 模式能从已发布应用拉起整个桌面，被视为安全问题。https://beekeepers.beyondtrust.com/general-40/rds-server-hardening-and-browser-hardening-when-pam-launches-session-via-rds-server-5573 ；https://support.citrix.com/external/article/133837/terminal-server-remoteapp-not-launching.html
  没有找到微软官方"RemoteApp 不是安全边界"的原话。
- 无缝模式的维护成本：Fusion 的 Unity 被砍（1.4）；Xpra 说"只 shadow 选定窗口"不可靠（1.6）。
- 屏幕共享 API 层面的坑：见 2.3（单窗口不含弹出窗口、最小化暂停、受保护内容黑块、黄边、帧池大小）。

## 对 PeerDesk 的启示

只基于上面查到的内容：

### A. 需求判断
- 企业 VDI、Linux/开源圈对"应用级/窗口级远程"有成熟需求和产品。消费级远控（TeamViewer、AnyDesk、Parsec、Splashtop、ToDesk、向日葵）本次没查到真正的单窗口远控，只有 TeamViewer 的屏幕共享式"选窗口"。
- 直接的用户需求证据很少：本次只找到 RustDesk #12382（10 票）和 #11420 下的一条评论，量级小，不能当成大需求。间接信号是 winapps 16.2k stars。这个功能对"Agent 常驻电脑"用户是否重要，要另外验证（可以直接问用户）。
- 对核心用户（在 Mac mini/Windows/Linux 主机上常驻跑 Agent）的自然用例是"盯住一个 Agent 窗口"和"不暴露整个桌面"，但这两条在本次资料里没有用户原话支持，只是推断。

### B. 最小"单窗口"模式（只看/控一个窗口，客户端仍是一个普通窗口）
所需（来自 2.3、第 4 节）：
1. 窗口枚举与选择：macOS 用 SCShareableContent 并过滤空白/后台窗口；Windows 用 HWND 枚举，过滤不在 Alt+Tab 的窗口。
2. 捕获：macOS 先用 `desktopIndependentWindow`（遮挡也能抓完整内容），但它不含弹出窗口和子窗口，菜单会丢；要带菜单就改用 display+including-app，但画面仍是整屏大小，需要裁剪和处理其他应用区域。Windows 用 CreateForWindow（1903+），弹出窗口、最小化、遮挡的行为要自己实测；窗口缩放要重建帧池并按 ContentSize 取子矩形；系统黄边要实测确认能否关闭。
3. 受保护/排除捕获的窗口会黑块，要诚实提示用户，不静默降级（与 CLAUDE.md 一致）。
4. 最小化时 macOS 流会暂停，要在界面上说明，而不是显示冻结画面。
5. 输入：客户端坐标需要映射到窗口坐标；注入时要把输入定向到目标窗口，且窗口被遮挡时的输入行为需要设计（本次没有找到业界做法）。
6. 编码：目标分辨率随窗口变化，要处理分辨率切换；静止后补清晰沿用现有机制，Xpra 的"静止后无损刷新"是同类做法。
7. 权限与安全：只暴露一个窗口并不阻止该应用打开别的应用或文件对话框逃逸（RemoteApp 的经验），不能对外宣称是安全边界。

### C. 完整无缝模式（远端应用窗口在本地变成独立窗口）
所需（来自 1.1、2.1、第 4 节）：
1. 窗口元数据通道：每个远端窗口的 id、标题、图标、位置、大小、z 序、状态（最小化/最大化/可见）、父子/所有者关系，增量同步；对应 RAIL 的窗口订单。
2. 客户端为每个窗口建原生本地窗口，处理 Dock/任务栏项、通知图标、Alt+Tab/Option+Tab 切换，本地移动缩放与远端同步（RAIL 的本地移动/缩放可借鉴）。
3. 弹出菜单、下拉、提示、对话框：作为独立顶层窗口跟踪，位置和 z 序要正确；这是所有实现中问题最多的部分（Mac RD 客户端菜单渲染在主窗口后面、弹窗不显示等）。
4. 多窗口各自捕获和编码（Xpra 做法：逐窗口、检测视频区域、静止补清晰），或整屏一路再裁剪，要权衡；本次没找到后者的公开实现。
5. 输入焦点、剪贴板、DPI/Retina、多显示器、重连后重新对齐窗口集合（Guacamole 的重复启动、RDP 重连后菜单失效）。
6. 宿主侧的窗口事件钩子在 Windows 和 macOS 上能否稳定获取，本次没有找到资料；Fusion 的 Unity 因依赖非标准内部手法被砍，说明依赖系统私有手法风险高。
7. 工作量大、历史上多个大厂产品仍在补坑（Windows App 2025-2026 仍在修 z 序、焦点、多显示器）。建议先做 B，用实测数据决定是否做 C。

### D. 建议先查的量尺（按 What→Why→How）
- 单窗口 + 弹出菜单：在目标 macOS/Windows 版本上实测 SCK/WGC 对菜单、下拉、最小化、遮挡、受保护窗口的行为，并记录。
- 单窗口分辨率变化时的编码重配延迟与卡顿。
- 选择是否值得做的前提：问目标用户（Agent 常驻主机用户）是否真有此需求，现有证据偏少。
