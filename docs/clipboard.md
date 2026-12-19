# 桌面剪贴板与文件连接

本说明适用于 `fix/clipboard-files-vault`。两端都要更新。剪贴板使用 PDC2 握手，拒绝旧的整包文件和内联指令。没有向旧端发送文件的回退路径。此改动只涉及桌面客户端。

## 为什么改

`9e73f3cf` 在画面连接上开一条独立 QUIC 流。图文和不超过 20 MiB 的普通文件共用这条流，较大文件或空目录才走文件管理。取文件连接还依赖进度窗口。Mac 的系统提供器一旦被索取文件 URL 就会取正文，剪贴板历史、同步或预览组件也能发起这种索取。日志能证实提前开始，无法据此确定具体读取进程。

[MS-RDPECLIP](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpeclip/) 和 [FreeRDP 的 cliprdr 调度](https://github.com/FreeRDP/FreeRDP/blob/master/channels/cliprdr/client/cliprdr_main.c)把可用格式、数据请求、文件内容请求分开。RDP 定义的是虚拟通道。PeerDesk 选择复用同设备的独立文件连接，沿用本项目的认证、权限、流量控制、目录和冲突处理。协议不与 RDP 互通，也不提供按字节范围随机读取。

## 谁负责做什么

1. 画面会话完成认证并获准同步后，双方只记录剪贴板初始版本。已有的剪贴板内容不回放。`clipsync/channel.rs` 在画面连接上使用一条短消息控制流，承载协议标记、一次性随机凭据与被控端首次变化通知。剪贴板正文、文件数量、名称和路径都不经过画面连接。
2. 任一端首次复制时，控制端请求同一设备的 `Purpose::FILES` 连接。文件管理先打开就复用，否则后台建立。反过来打开文件管理也复用这条连接。文件窗口与进度窗口都不持有传输决策权。独立连接仍共享物理网络带宽。
3. 被控端在 FILES 会话校验对端指纹、画面签发的 256 位凭据和剪贴板权限。凭据仅能领取一次，画面关闭即撤销。文件还要同时满足两个会话的文件权限和双方能力。单独连接文件管理无法凭此启动剪贴板。仅观看会撤销旧代的请求与缓存，恢复控制后重新建立同步基线。
4. 文本、PNG 和文件控制消息使用 FILES 上的剪贴板流。文件复制只公告代次和顶层数量，系统登记格式后返回本次实际写入的版本。对方取数时才核对本地版本、路径和目录，所有大小的文件都由文件管理引擎另开流传输。复制后重选、取消或断线使旧提供器失效，同一代多个并发请求共用一次下载。断线后下一次复制重新请求连接。
5. `FileTransfer` 只在控制端实际启动文件任务时创建。进度表示传到接收端暂存目录。系统随后完成粘贴，目标目录权限、空间或应用限制仍可能使最后一步失败。没有截获粘贴键，也不会替用户向其他窗口注入按键。

## 操作系统边界

- **macOS Finder**　[Apple 提供器回调](https://developer.apple.com/documentation/appkit/nspasteboarditemdataprovider)只表示索取数据。参考 [RustDesk 本地标记](https://github.com/rustdesk/rustdesk/blob/master/libs/clipboard/src/platform/unix/macos/item_data_provider.rs)与[目标检测](https://github.com/rustdesk/rustdesk/blob/master/libs/clipboard/src/platform/unix/macos/paste_observer.rs)的思路，PeerDesk 给这一批文件公布一个随机临时文件 URL，限制在本机并标记为私密。预读 URL 或打开原标记都不下载。仅在这次复制有效期间用 FSEvents 监听用户目录，其他名字的事件立即丢弃，不记录或上传。目标必须是本代随机标记的真实副本，路径与内容都要匹配。每项先写到目标目录的私有暂存区，再以排他重命名落地，重名自动编号。目标被替换时不能删掉用户的新文件。
- Mac 当前支持用户主目录中的普通 Finder 目录，排除隐藏目录、Library、链接绕转和主目录以外的位置。外接盘、网络盘、部分云目录和直接向聊天软件粘贴附件请用文件管理。系统未授权写入或事件未送达时可能只留下说明文件，可手动删除。第三方程序若真的把完整标记复制到允许的目录，也可能触发下载。已落地的独立文件不会因后续取消被删除。
- **Windows**　使用 [延迟渲染](https://learn.microsoft.com/en-us/windows/win32/dataxchg/clipboard-operations#delayed-rendering)的 CF_HDROP。提供路径前取齐这一批文件。未实现 [Shell 的逐项 IStream](https://learn.microsoft.com/en-us/windows/win32/shell/clipboard#cfstr_filecontents)。实际索取该格式的第三方程序也可能触发传输。
- **Linux X11**　TARGETS 查询只枚举格式，实际读取 URI 列表才取数。剪贴板管理器也可能请求 URI。测试使用隔离 Xvfb。没有原生 Wayland 验收。

## Mac 控制 Windows 时定位提前取数

切窗、展开右键菜单再取消，都应无正文、无进度窗、无目标文件。当前仍使用 Windows 延迟 CF_HDROP。预读这个格式和用户粘贴走同一回调，日志用于复测，不判定用户意图。已有记录中，12 月 12 日的 Files 属于旧版，12 月 18 日有一次剪贴板文件连接未就绪，均不能证明新版切窗时已读正文。

用双端同版、单会话、单向复制和合成文件。同步录制 Mac 会话窗口与 Windows 本机屏幕，标记复制、切窗、右键展开、点击粘贴或按 Ctrl+V、首次弹窗、目标目录新增文件的时间。控制端居中的“传输中”浮层只在 Mac 画面上显示。若 Windows 本机也出现窗口，另核对窗口所属应用。只保留匿名事件时间和阶段，删去路径、名称和设备信息。

按两端日志的 UTC 时间和 `clip_file id=… stage=…` 对齐。序号只在同一方向、同一次剪贴板连接内有效。重连后重新分段。系统在登记返回前也可能发起读取，provider_read 偶尔会领先 published。两机时钟未校准时不要直接比较跨机毫秒差。

|记录端|阶段|能证明的事实|
|---|---|---|
|Mac|announce|公告进入发送队列|
|Windows|published|系统提供器登记成功|
|Windows|provider_read → fetch|首次未缓存取数，随后请求进入发送队列。预读也可能触发|
|Mac|task|控制端创建传输任务并通知界面，尚不能证明已显示窗口|
|Mac|progress_draw / progress_drop|控制端首次调用浮层绘制、之后释放浮层。包括替换与关窗，不能证明屏幕已呈现或系统弹窗归属|
|Windows|first_data|接收端成功处理第一块非空正文。空文件或空文件夹无此记录|
|Windows|staged / staging_failed|暂存目录校验结果。最终目标需现场核对|
|任一端|cancelled|活动请求或任务被取消、撤销或失效，包括中断|

控制端另查 `viewer_focus focused=true initial=false`，表示观察到远程窗口由失焦变为聚焦。`initial=true` 只是首帧状态。聚焦可与进度时间对齐，不能据此确认右键选项、Windows 内部窗口切换或实际粘贴意图。

每轮重新复制。A 依次只复制、切窗、展开菜单再取消，应止于登记。B 分别右键粘贴和 Ctrl+V，首次请求应在操作后，单次任务、单次首块记录。再测同一批重复粘贴（允许命中缓存）、多文件、重名、空目录、取消、断开与重连后重新复制。记录正文哈希和目录结构是否一致。若发生提前取数，再对照关闭第三方剪贴板应用前后行为。仅隐藏浮层不会阻止传输。

## 回归入口

```sh
cargo test --locked -p peerdesk-core --lib clipboard
cargo test --locked -p peerdesk-net --lib clipsync
cargo test --locked -p peerdesk-net --test clipboard --test quiet
cargo test --locked -p peerdesk-platform --lib clipboard
cargo test --locked -p peerdesk-platform --test virtual_paste
cargo test --locked -p peerdesk --lib paused_view_rejects_late_file_offers_writes_and_progress
xvfb-run -a -s '-noreset -screen 0 1440x900x24 -nolisten tcp' env PEERDESK_TEST_XVFB=1 cargo test --locked -p peerdesk-platform --test virtual_paste --test x11_regression -- --ignored --test-threads 1
```

在 Mac 上还要验证临时目录中的真实 FSEvents 用例 `file_url_preview_does_not_transfer_until_a_marker_copy_lands`。它不会修改系统剪贴板。随后用两台运行同版客户端的机器做以下验收。

- Win 复制小文件、多文件、超过 20 MiB 的文件和含空子目录的文件夹。Mac 打开历史工具，查询格式和 URL，不粘贴。应无正文流、无进度窗口。
- 在 Finder 桌面和下载目录分别用快捷键和菜单粘贴，重复粘贴，核对文件哈希、同名自动编号、目录结构与标记清理。再交换方向。
- 分别先打开文件管理、先复制文本。验证只有一条文件连接，关闭文件管理后仍可粘贴。传输中断开文件连接，画面应继续。旧清单失效，下次新复制可重建。
- 再测仅观看、关闭文件权限、链接、磁盘空间不足和取消。平台用例通过不能代替这些人工验收。
