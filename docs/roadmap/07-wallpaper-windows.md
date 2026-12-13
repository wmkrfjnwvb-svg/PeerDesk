# 07 Windows 共享画面隐藏部分壁纸

基线 `2a0d8da52d4ef5c23b4c1e1f4e83fd806df17575`，代码 `05b7c30d6af683238622a018220caa2fc05f8530`。

## 使用范围

Windows 图形被控端在 **设置 → 这台电脑 → 对远端隐藏部分壁纸** 选择，默认关闭，下次画面连接生效。用户本地屏幕、桌面图标、壁纸配置和其他会话不变。本项只减少视觉干扰，**不能保护隐私**。窗口附近、屏幕边缘、纯色块、透明窗口内和未核实的区域仍可能显示壁纸。没有测出带宽收益。

初版支持单屏，屏幕总像素不超过 4096 × 2160。要求 Explorer 桌面图标已经隐藏，设置时和打开画面时露出足够的带纹理壁纸。程序不会替用户隐藏图标。全屏应用挡住壁纸、系统无法单独绘出背景、只有纯色背景或外壳窗口结构不符合条件时，启用检测失败并保留原设置。已启用时首次采集失败会返回错误，可在被控端关闭本项再连接。

## 研究与取舍

- [X11 实现与边界](07-wallpaper.md) 使用服务器端子窗口裁剪。核对 `crates/platform/src/windows.rs` 后确认 Windows 的 DXGI 桌面复制和 GDI 截屏拿到的是合成结果，无法套用同一做法。单看某个像素的颜色无法区分图标、弹窗和背景。
- 核对本机 `windows 0.62.2` 的 `Win32/System/RemoteDesktop`、`UI/Shell` 和 `UI/WindowsAndMessaging` 绑定。远程桌面服务有 `WTS_PERF_DISABLE_WALLPAPER` 与 `WRDS_PERF_DISABLE_WALLPAPER`，PeerDesk 采集现有交互桌面，没有 RDP 会话可设置。调用 `IDesktopWallpaper::SetWallpaper` 或 `SPI_SETDESKWALLPAPER` 会改动本机，且崩溃、多会话和用户主动换壁纸都使还原难以可靠处理。
- 使用 [PaintDesktop](https://learn.microsoft.com/windows/win32/api/winuser/nf-winuser-paintdesktop) 在独立内存位图绘制候选参考图。核对了本机 `Win32/Graphics/Gdi` 绑定，未在 Windows 真机确认所有系统版本、主题或颜色配置的渲染结果。每次打开都要求参照与实际可见的采集副本一致。不要将成功调用 API 视为已隐藏壁纸。
- [EnumWindows](https://learn.microsoft.com/windows/win32/api/winuser/nf-winuser-enumwindows) 可以列出顶层窗口，但无法提供与 DXGI 同一时刻的完整合成层。Explorer 的窗口类名也不是稳定契约。为此将窗口保护、图标状态、工作区和严格图像核对同时作为条件，不识别时宁可少隐藏。新系统、动态背景、HDR 与旋转显示器可能不支持。

## 设计与工作记录

1. 沿用图形被控端 `local_screen_in`，独立标记 `hide-windows-wallpaper-tiles` 只保存在本机应用目录。启用前先用 GDI 内存副本核验。设置读取错误时拒绝采集。没有增加远程协议、命令行、无人值守服务或单步操作开关。
2. 开启后每次打开或重开检查显示器、几何、外壳与图标列表。仅接受与 `GetShellWindow` 同属一个进程且占满屏幕的 Progman 或 WorkerW 桌面容器，要求能找到唯一的 `SHELLDLL_DefView → SysListView32` 且图标列表不可见。通过 `SPI_GETWORKAREA` 排除工作区以外的区域。每个新画面只枚举一次顶层窗口，保护其他可见且未最小化的窗口矩形，包括任务栏、工具栏和弹窗。处理后再次确认图标仍不可见。没有枚举进程或读窗口标题。
3. 每次打开保留一份独立参考图和块状态，重用到该采集器关闭。保留 DXGI 等待和变化检测。只有开启本项的会话绕开 GPU 直接缩放，读取原始 CPU 副本。GDI 首帧和 DXGI 后续帧都在交付前处理，不把原始画面交给编码器。关闭选项的会话不做参考绘制、额外回读或窗口枚举。
4. 按 32 × 32 像素分块。候选块本身有纹理，且以它为中心的九块全部位于工作区、远离保护窗口，并与同位置参考的每一个 RGB 像素相同，才将中心块填黑。首帧至少验证 16 个可清除块。先记录比较结果，后修改共享副本，防止处理结果干扰相邻块判断。没有色差容差、透明色猜测或采集前遮挡窗口。
5. 先写同纹理弹窗、任务栏、单比特差异和几何变化测试，再连接系统 API 和界面。补测发现窗口接近全屏只余窄条时，按所有露出的块计数会误报失败。改为只统计周围九块均不受遮挡的候选区。已经核实过的会话允许整个桌面被覆盖。有候选区却无匹配、图标重现、布局变化或查询失败时丢弃该帧，沿用已有采集重试，在恢复前观看端可能保持上一帧。当前帧与窗口枚举之间仍有时间差，未核实区域可能保留背景。

## 验证边界

- 轻量 rustc 测试使用仓库的遮罩代码和 Screen 相关方法，3 项通过。覆盖与壁纸完全相同的前台窗口、任务栏、单比特变化及邻域、纯色拒绝、首次全屏拒绝、已核实后全屏或窄条、参考失效、尺寸变化和原图不变。在非 Windows 平台的单元测试中也编入纯遮罩模块。
- 使用本机已缓存的 `windows 0.62.2` 元数据对新增桌面 API、GDI 代码和实机用例做 `x86_64-pc-windows-gnu` 隔离类型检查。外围采集器和接口用桩代替。隔离 Clippy、rustfmt、git diff --check 均通过。复杂度与重复扫描后拆分了图标枚举和块比较。变异工具仅扫描，未测覆盖率或变异得分。
- Linux 主机优化构建的合成条纹微测，10 个重合窗口矩形、每种尺寸 21 次，只计遮罩处理，不计源图准备、窗口查询、DXGI 回读、编码和网络。最后一次 1920 × 1080 中位数 2.01 ms，3840 × 2160 中位数 12.21 ms。每个 4K 连接额外保留约 32 MiB 参考图。真实 Windows 端可能有明显的帧率损失。

未运行完整 Cargo 构建或真实 Windows 桌面。集成时先运行下列测试，最后一项仅在符合条件的交互式 Windows 测试桌面执行。

```sh
cargo test -p peerdesk-platform --lib wallpaper
cargo test -p peerdesk --lib wallpaper_preference_is_opt_in_and_per_host
cargo test -p peerdesk-platform --lib wallpaper_windows_verifies_gdi_and_desktop_duplication -- --ignored
```

实机还需验证显示图标、切换壁纸、移动窗口、拖动菜单、通知弹窗、任务栏自动隐藏、缩放与分辨率变化、插拔显示器、会话重开及崩溃退出。对照两端像素和本机壁纸设置，分别量 CPU、显存回读、显示帧率、实际码率与端到端延迟。通过前不承诺特定 Explorer 版本能够启用。
