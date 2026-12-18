# 桌面剪贴板同步

## 复制和粘贴的边界

旧版本把复制当作传输开始。文件还在路上时，接收端没有可供系统查询的文件格式。即使只在被控端本机粘贴，复制大文件也会先报超限。12 月 12 日的日志中，13:00 有复制时的超限提示，13:48 有文件开始发送、会话结束前没有完成的记录。日志没有记录系统菜单状态。

新版桌面端对文件采用格式公布、按需取数的方式。参考 [RDP 剪贴板协议](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpeclip/)、[FreeRDP 的 cliprdr](https://github.com/FreeRDP/FreeRDP/blob/master/channels/cliprdr/client/cliprdr_main.c) 和 [RustDesk 的剪贴板](https://github.com/rustdesk/rustdesk/blob/master/libs/clipboard/src/lib.rs)。PeerDesk 沿用自己的 QUIC 帧格式、分块校验和文件管理引擎。

1. 双方协商 CLIPBOARD、CLIPBOARD_FILES 和 CLIPBOARD_PULL。文件权限关闭时不公布文件。只有前两个能力的旧端继续按原协议传文件。
2. 复制时仅发 List（世代号、顶层条目数）。此时不读文件内容，不建立文件连接，不向对方发文件名或本机绝对路径。新复制撤回旧清单。
3. 接收端向系统登记虚拟文件。系统索取数据后发送 Fetch，源端再次核对剪贴板版本和路径。快捷键、菜单、触摸粘贴共用此流程。有些剪贴板管理器也会主动取数据，系统请求不能等同于用户点击。
4. 先扫描清单。可由旧格式完整表达的普通文件合计不超过 20 MiB 且至多 1000 个时，走原剪贴板可靠流，按块发送并验证哈希。更大或含空目录的选择复用文件管理通道。控制端按需建连，检查与画面会话的设备身份一致，并在画面存续期间保留通道。
5. 接收端先写入随机暂存目录，确认顶层项数后交给系统。重复读取使用同一批成功结果。写入失败、取消或会话消失不会冒充成功。回执确认暂存完成，最终粘贴位置和应用自身的复制结果由本机系统决定。
6. 控制端对 2 MiB 起的小文件包和所有走文件管理的请求显示进度、速度、预计时间、可展开的文件列表和取消。文本和 PNG 仍走原来的主动同步，限额分别为 4 和 16 MiB。

## 跨平台的职责边界

- 参照 [MS-RDPECLIP](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpeclip/) 的格式公布和数据请求分离方式。协议层处理协商、权限、版本和撤回，文件层处理校验、进度、取消和暂存。系统适配器只公布格式并在需要数据时索取本地路径。没有引入全局按键拦截，也不要求两端使用同一操作系统。
- 每一代清单由 `FileOffer` 管理。同代的并发请求、多个文件和重复读取共用一次结果，失败或取消后需要重新复制。撤回、断开、下载中换剪贴板均不能再交出旧路径。系统已经交给其他应用的副本无法撤回。
- 登记中的同步查询不能阻塞登记本身。其他线程收到系统通知后可以立即排队，只有登记成功才会取文件。原生调用返回时须先提交结果再释放工作线程，否则线程池复用该线程执行第一次粘贴时会被误认为重入。跨平台回归见 `clipsync::offer` 和 `paused_view_rejects_late_file_offers_writes_and_progress`。
- [Windows 虚拟文件](https://learn.microsoft.com/en-us/windows/win32/shell/clipboard#cfstr_filecontents) 和 [Apple 文件承诺](https://developer.apple.com/documentation/appkit/nsfilepromiseprovider) 适合支持逐文件取流的目标。本版保留可直接交给 Explorer、Finder 和文件管理器的本地路径，整批取数后一次交付。普通系统 provider 不能鉴别消费者是否源自用户操作。

## 平台约束

- Windows 使用 [WM_RENDERFORMAT 延迟渲染](https://learn.microsoft.com/en-us/windows/win32/dataxchg/clipboard-operations#delayed-rendering) 和 CF_HDROP。远端清单附带 ExcludeClipboardContentFromMonitorProcessing，历史排除标记本身可直接读取。登记后 [剪贴板序号](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-getclipboardsequencenumber) 可能直到实际渲染才递增，用所有者窗口识别本进程。
- macOS 用 [NSPasteboardItemDataProvider](https://developer.apple.com/documentation/appkit/nspasteboarditemdataprovider) 提供每个顶层项目的文件 URL。远端清单用 [CurrentHostOnly](https://developer.apple.com/documentation/appkit/nspasteboard/contentsoptions/currenthostonly) 限制在当前 Mac，每项带 [ConcealedType](https://nspasteboard.org/) 供本机剪贴板历史和其他会话跳过。系统登记返回前的索取不启动下载。读取前和下载后都核对剪贴板版本。
- Mac 收到清单时只登记格式。历史工具若无视隐私标记、主动索取文件 URL，系统提供器仍会收到与 Finder 粘贴相同的回调，可能提前启动传输。快捷键和菜单粘贴都保留，无需监听全局键盘。
- Linux [X11 selection](https://www.x.org/releases/current/doc/xorg-docs/icccm/icccm.html#Selections) 取数前后复核所有者，提供 text/uri-list 和 x-special/gnome-copied-files。这里没有覆盖纯 Wayland。
- 系统提供器有同步等待窗口，特别慢的传输可能超过应用等待时间。成功暂存的文件必须在系统继续引用时可用。不要在回执时删除。
- 系统标记为敏感的剪贴板不对外同步。诊断不记录剪贴板内容。

## 回归入口

- 核心单元测试覆盖格式边界、旧端兼容、截断、分块和哈希。
- 网络集成测试 clipboard 覆盖双向文本、图片、旧版文件和权限。
- 平台集成测试 virtual_paste 使用真实 QUIC、文件管理和临时文件系统，覆盖尚未粘贴、失效清单、重复读取、双向大小文件、空目录、取消、写入失败及下一次复制恢复。
- `cargo test --locked -p peerdesk-platform --lib clipboard::mac_files` 检查登记期索取、过期请求、立即粘贴、多项共用、取消和下载期间换剪贴板。Win → Mac 实机另用超过 2 MiB 的文件和空目录，开启通用剪贴板和遵守隐私标记的历史工具。分别验证复制后不粘贴时无进度窗口、无文件通道和传输，立即在 Finder 用快捷键或菜单粘贴时仅发起一次，换内容后不交出旧路径。
- X11 的忽略用例仅在隔离 Xvfb 中启用。Windows Explorer、macOS Finder 和第三方剪贴板管理器还需分别验证，尤其是慢链路和多文件。
