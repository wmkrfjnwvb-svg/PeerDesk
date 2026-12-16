# 12 单应用共享：Linux 单窗口只读实验

第一阶段把授权范围缩到一个窗口。每次由共享方在本机指定一个观看设备，再在系统选择器中选一个窗口。只支持直连、一次会话。**尚未通过真实桌面隔离验收，不应用于敏感内容。** 普通 `host`、桌面常驻服务、无人值守和别的共享会话各自独立，本命令不会收紧它们的权限。若目标是设备只能分享这一个窗口，先关闭其他远程入口。

## 试用

共享端需要 Linux Wayland、`/usr/bin/python3`、PyGObject（Gio、GLib、Gst、GstVideo）、支持窗口的 xdg-desktop-portal ScreenCast v6 后端、PipeWire 及 GStreamer 1.0 插件。用 `gst-inspect-1.0 pipewiresrc` 检查 `fd`、`target-object`、`dont-reconnect` 都存在，另需 videoconvert、videoscale、appsink。只有门户版本号还不够，后端必须为该窗口返回 `pipewire-serial`。缺条件时停止，不能改走桌面采集。

1. 观看方在 Linux 上运行 `peerdesk share-window --viewer-id`，读取或创建默认数据目录的身份。通过可信渠道把输出的 64 位十六进制证书指纹交给共享方，不传私钥。下文尖括号均为占位符。
2. 共享方执行 `peerdesk share-window <本机局域网地址:端口> <观看设备指纹>`，核对观看方，在系统弹窗中选一个无敏感信息的测试窗口。取消即退出。取得首帧后才开始监听，向观看方提供监听地址和这一次的临时指纹。
3. 观看方保持同一个默认数据目录。桌面客户端可填直连地址观看，须核对对端身份。需要强制校验临时指纹时用 `peerdesk connect <地址:端口> --pin <临时指纹> --seconds 10 --snapshot window.bmp` 验证。该命令会在观看方保存最后一帧，普通命令行连接只统计接收结果。
4. 首帧和等待连接各限时 120 秒。首个连接证书不符便结束，其他设备可能借此打断等待。共享方可按 Ctrl+C 或用系统停止共享。恢复、换人、换窗口都要重新执行并授权。

## 为什么单独接一条路径

- 观察仓库：`crates/client/src/source.rs` 提供整屏和演示源，`crates/platform/src/x11.rs` 从显示器采集，`macos.rs` 用显示器过滤器。裁剪整屏会带进遮挡窗口、通知和桌面。原有多显示器切换也不能证明窗口身份。参见 [已有窗口模式调研](../research/R-window-mode.md)、[Linux 采集对照](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/077383f8523df4b4d7b6520c90d96a3bf783c1b3/docs/research/chrome-linux.md)。
- 对照 [WebRTC screencast_portal.cc](https://github.com/webrtc-mirror/webrtc/blob/main/modules/desktop_capture/linux/wayland/screencast_portal.cc#L227-L230) 第 227–230、392–408、427–437 行。沿用单源请求和门户提供的 PipeWire 连接。这里增加强制回验，缺失类型一律拒绝。
- [ScreenCast 接口定义](https://github.com/flatpak/xdg-desktop-portal/blob/main/data/org.freedesktop.portal.ScreenCast.xml#L235-L249) 第 235–249、276–305、342–350 行明确节点编号可复用，窗口类型为 2。请求 `types=2, multiple=false, cursor_mode=1, persist_mode=0`。不恢复授权。Start 只接受一条类型严格为无符号 32 位的 WINDOW 流，且序列号为有效无符号 64 位整数。收到拒绝、类型不明、混合位、多个源或序列号缺失就不打开媒体连接。
- [PipeWire gstpipewiresrc.c](https://github.com/PipeWire/pipewire/blob/master/src/gst/gstpipewiresrc.c#L1333-L1370) 第 1333–1370 行说明 `target-object` 和禁止重连标志的映射。仅在门户的受限文件描述符上按序列号连接。没有节点编号重试、默认屏幕、X11、摄像头或演示回退。窗口流停止、门户关闭、采集进程退出均中断传输。父进程退出时子进程可从管道挂断获知。

## 权限与数据

`crates/client/src/window_share/portal.py` 由 Rust 内嵌，使用系统 Python 隔离模式。GStreamer 等比缩放加黑边，固定 1280×720 RGBA 布局，经匿名管道送给读取线程。异常尺寸、偏移、跨行填充和残帧拒绝，非全不透明像素置黑。仅保留最新帧，复用 PeerDesk 的 H.264、QUIC 和到达报告，发送上限 30 fps。原始管道每帧约 3.52 MiB，采集频率由源决定，尚未测 CPU、延迟、画质或功耗。

`window_share/mod.rs` 使用临时共享身份。TLS 验证证书私钥签名后比对唯一观看方证书指纹，匹配才进入免密码协议握手。只接受画面用途。能力按白名单声明，禁用输入、文件、终端、剪贴板和声音，不传显示器列表和主机名，不提供电源执行器或会话记录。即使收到输入也只有丢弃器。直连双方仍能看到网络地址和协议所需信息。

信任边界是本机系统、合成器、门户和媒体插件。应用自己显示的其他文档、标签、嵌入内容、弹窗和窗口装饰可能随窗口传出，观看方可录制。系统若把别的内容合成进该窗口，元数据检查无法识别。停止不会抹去已送达或在途的帧，观看方可能保留最后一帧。没有实现应用进程沙箱、跨窗口跟随或远程交互。不能以此声称绝对隔离。

## 工作与验证记录

1. 阅读项目交接、单窗口和采集调研，核对官方接口。先用只取首条序列号的实现运行测试，出现 8 个断言失败和 2 个错误。加入单源、类型和序列号验证，再接授权与媒体管道。
2. 在 `crates/client/src/window_share` 运行 `/usr/bin/python3 -B -m unittest test_portal`，6 项通过。使用内存 GLib 消息和替身验证选择参数、拒绝前不打开媒体连接、取消后退订及异常布局。mutator 选测窗口判定、选择参数、描述符和布局共 24 处变异，全部被检出。未覆盖全部变异。
3. 独立 rustc 测试夹具只读引用已有较早版本依赖，4 项通过，含回环 QUIC 证书匹配与拒绝、非法参数、透明及残帧、断流和权限。未验证当前分支完整构建。合并时复跑 `CARGO_INCREMENTAL=0 cargo test --no-fail-fast -p peerdesk --lib window_share`。rustfmt 和 git diff --check 通过。crapper 仅测圈复杂度，拆分后最高 9，无覆盖率和 CRAP 分值。dryer 未报重复。
4. 本环境缺少 GStreamer GI，未接触真实桌面，未测试实际门户、插件协商和跨机显示。未启动 Actions 或全工作区构建。

发布前用隔离测试桌面，分别给背景、另一应用、同应用第二窗口放不同醒目标识，逐帧检查接收端录像。覆盖遮挡、通知、切换焦点、窗口移动缩放、最小化、关闭再开同名窗口、断开门户、挂起恢复、登录锁屏、重连及取消。任何非授权标识出现或自动换源均为阻断问题。再用测试替身验证输入、文件、终端、音频、选屏和电源请求均无宿主副作用。通过后再考虑 GUI、其他平台独立窗口 API 和应用隔离环境。
