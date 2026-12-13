# 12 单窗口共享：本机确认、仅观看和停止

Linux Wayland 实验功能。一次授权只对应一个系统窗口、一张观看设备证书、一次直连。启动入口仍在命令行，选窗后有本机图形确认框和停止按钮。**尚未通过真实桌面验收，请只用无敏感信息的测试窗口。** 不支持输入、同应用多窗口跟随、后台自动许可或共享中改选。

## 使用

1. 观看方在 Linux 上运行 `peerdesk share-window --viewer-id`。它读取或创建默认数据目录的设备身份。通过可信渠道向共享方提供显示的 64 位十六进制证书指纹，不传私钥。
2. 共享方运行 `peerdesk share-window <本机局域网地址:端口> <观看设备指纹>`，占位符换成实际值。先在系统弹窗中只选一个窗口，再核对 PeerDesk 本机确认框中的完整观看指纹。默认取消，点“允许本次观看”才继续。整个选窗、确认和等待首帧限时 120 秒。
3. 本机显示“正在等待观看设备连接”和“停止共享”。拿到首帧后才监听。把终端中的监听地址和本次临时指纹发给观看方。两分钟内未连接、首个连接指纹错误均会结束本次共享。
4. 观看方使用同一数据目录直连。新版桌面控制端在工具栏标记为被控端要求的仅观看，不能恢复控制。命令行可用 `peerdesk connect <地址:端口> --pin <本次临时指纹> --seconds 10 --snapshot window.bmp` 强制核对指纹并保存末帧。命令行显示仅观看提示，不显示实时画面。截图会留在观看设备上。
5. 成功握手后共享方的状态框变为“正在共享一个窗口”。停止方式包括点击“停止共享”、关闭状态框、系统停止共享或终端 Ctrl+C。再次启动必须重新选窗和确认。画面静止时同样能停。中断会返回连接结束或采集已停的诊断，不能承诺远端立即擦除已收到的内容。

共享端需要系统 Python 3、PyGObject（Gtk 3.0、Gio、GLib、Gst 和 GstVideo 1.0）、Wayland、支持窗口且返回 `pipewire-serial` 的 ScreenCast v6 后端、PipeWire 和 GStreamer。用 `gst-inspect-1.0 pipewiresrc` 核对 `fd`、`target-object`、`dont-reconnect`，另需 videoconvert、videoscale、appsink。缺任一条件、停止窗口无法映射或用户取消则不提供分享，不改采桌面。

## 检查与改动

- 原实验在 `window_share/mod.rs` 禁用了五项权限，但 `HostOptions.view_only` 仍为默认的 false，握手回调仅接受 PICTURE。这样控制端无法识别强制限制，且旁路流无法使用仅观看的统一拦截。先加断言并看到原代码失败。现在开启强制仅观看，原始 Hello 必须是 PICTURE，由 `net/src/host.rs::admit` 转成 VIEW_ONLY，窗口回调只接受转换后的用途。保留分项禁用和丢弃输入的第二道限制。文件、终端、剪贴板、音频、电源、显示器列表均不开。QUIC 先验证持有私钥，再核对本次唯一指纹。共享方每次使用临时身份。
- `window_share/portal.py` 只请求 WINDOW、单源、隐藏指针、不持久化。严格检查一条流、无符号 source_type=2 和不可复用的有效序列号。节点编号可能复用，不能单靠编号重连。窗口通过校验后才显示逐次确认，明确同意后才打开门户的受限 PipeWire 连接。只按序列号连接并禁止重连。没有裁屏、屏幕、演示或摄像头后备源。详见 [门户规范第 235–249、276–305 行](https://github.com/flatpak/xdg-desktop-portal/blob/main/data/org.freedesktop.portal.ScreenCast.xml#L235-L305)、[WebRTC 单源请求](https://github.com/webrtc-mirror/webrtc/blob/main/modules/desktop_capture/linux/wayland/screencast_portal.cc#L227-L230)、[PipeWire 目标和重连标志](https://github.com/PipeWire/pipewire/blob/master/src/gst/gstpipewiresrc.c#L1333-L1370)。
- 共享方子进程经私有管道接收观看方指纹和握手完成信号。GTK 只用 Wayland。停止按钮和关闭窗口都结束采集子进程，操作系统释放门户连接。父进程检测像素管道结束，优先中断等待或发送并显式关闭整个临时 QUIC 端点，最多等 500 毫秒发送关闭通知。子进程检查系统撤权、流错误和父管道挂断。状态更新表示握手完成，不证明对方已解码。采集保持等比加边的 1280×720 RGBA，发送上限 30 fps，透明像素置黑，残帧不发。
- `net/src/controller.rs` 已把 VIEW_ONLY 通知给屏幕接收器，桌面控制端沿用现成的强制仅观看标记。新增 `remote/watch_notice.rs` 让普通命令行在握手后也能看到限制。保留画面计数，工具输出不加提示，旧端即使不识别标记仍由共享端拒绝控制。

## 验证记录

- `cd crates/client/src/window_share && /usr/bin/python3 -B -m unittest test_portal`，9 个测试通过。使用 GLib 内存消息和 GTK 替身，覆盖错源、多源、缺序列号、门户取消、有效选窗后拒绝、确认框关闭与默认取消、停止入口不可见、连接通知、按钮和关闭动作。没有调用系统选择器。mutator 选测窗口判定、选择参数、确认和停止共 24 个变异，全部检出。
- 局部 rustc 夹具只读引用已有依赖，5 个单窗口测试和 1 个 CLI 提示测试通过。真实本机回环 QUIC 中，指定证书通过、错误证书被拒，模拟观看端发普通画面 Hello 并收到 VIEW_ONLY 且无文件浏览能力。测试用恒定色帧，收到了视频包，再触发停止信号，在 5 秒测试时限内观测到观看端连接关闭。测试没有验证真实窗口像素、解码或 GUI 呈现。CLI 测试覆盖仅观看、普通和工具模式。
- rustfmt 和 git diff --check 通过。crapper 只测窗口模块圈复杂度，最高 8，未算覆盖率和 CRAP 分数；dryer 未报重复。未运行整仓构建或 Actions。合并时分别运行 `CARGO_INCREMENTAL=0 cargo test --no-fail-fast -p peerdesk --lib window_share` 和 `CARGO_INCREMENTAL=0 cargo test --no-fail-fast -p peerdesk --lib watch_notice`。

## 尚待验证的边界

依赖系统合成器、门户和插件正确隔离。所选窗口自己展示的其他标签、嵌入内容和敏感文字可能被录制。普通 host、无人值守和其他会话独立存在，本命令不会收紧这些入口。不能将单窗模式宣传为整机隔离。

当前环境缺 GStreamer GI，未连接真实桌面。发布前需在隔离测试机给背景、其他应用、同应用第二窗口放不同标识，逐帧检查遮挡、移动、缩放、最小化、锁屏、挂起恢复、关闭后重开同名窗口。验证取消及窗口类型异常时没有监听，静止时停止和门户撤权也会断连，旧控制端发送输入或工具请求没有宿主副作用。任何未授权标识、自动换源、没有停止入口的传输都阻止发布。
