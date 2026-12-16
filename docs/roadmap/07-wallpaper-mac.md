# 07 macOS 共享画面隐藏壁纸的边界与验证

2026-12-12 · 采集基线 `8d0a725` · 离线核验工具 `8890882`

**macOS 暂不提供此开关，普通整屏共享仍会显示壁纸。** 在现有公开接口中，未核实到能单独移除壁纸、保留图标和程序坞（Dock）并跟随桌面变化的方案。未新增用户设置、权限请求或运行时分支。此功能的目标是减少背景干扰，无法用作隐私保护。

## 核对结果

1. 图形被控入口 `crates/client/src/gui/app.rs:3313–3317` 和 `crates/client/src/local.rs:83–100` 仅在 Linux 和 Windows 读取隐藏选项。Mac 的 `crates/platform/src/macos.rs:398–430,508–552` 先检查录屏权限，再从可共享内容按显示器编号选屏，以空排除列表创建整屏流。
2. [Apple 对可共享内容的说明](https://developer.apple.com/documentation/screencapturekit/scshareablecontent/getexcludingdesktopwindows(_:onscreenwindowsonly:completionhandler:)) 把 Finder、Dock、Desktop 都列作 `excludeDesktopWindows` 的例子。这个参数控制枚举结果。只改 `macos.rs:416` 的布尔值不会把壁纸标记传入 [SCContentFilter](https://developer.apple.com/documentation/screencapturekit/sccontentfilter)。
3. [项目锁定的 objc2-screen-capture-kit 0.3.2 绑定](https://docs.rs/objc2-screen-capture-kit/0.3.2/src/objc2_screen_capture_kit/generated/SCStream.rs.html#254-316) 第 260、276、294、313 行说明，显示器的窗口或应用排除模式包含桌面背景和 Dock，包含模式一并排除二者。第 212 行的菜单栏选项也不能单独恢复 Dock。[backgroundColor](https://developer.apple.com/documentation/screencapturekit/scstreamconfiguration/backgroundcolor) 指定输出底色，没有承诺覆盖已经合成的壁纸。按应用或窗口名单重组还得处理后开的菜单、弹窗和应用，见 [窗口模式调研 §2.3](../research/R-window-mode.md)。
4. [Quartz 排除桌面元素](https://developer.apple.com/documentation/coregraphics/cgwindowlistoption/excludedesktopelements) 明确包括背景和图标。[桌面](https://developer.apple.com/documentation/coregraphics/cgwindowlevelkey/desktopwindow) 和 [图标](https://developer.apple.com/documentation/coregraphics/cgwindowlevelkey/desktopiconwindow) 有不同的标准层级，但 [SCWindow.windowLayer](https://developer.apple.com/documentation/screencapturekit/scwindow/windowlayer) 只表示相对层级，不能证明某个窗口只画壁纸。应用名、窗口名、全屏面积和层级均不足以作为选择依据。
5. `macos.rs:482–499,608–650,677–718` 使用视频范围 420v，支持运行时改变尺寸，直接交出显存帧。与仓库核过的 [Chromium 和 WebRTC 采集路径 §10](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/077383f8523df4b4d7b6520c90d96a3bf783c1b3/docs/research/chrome-mac.md) 对照，不能把这里的缓冲当作带透明度或图层标签的 RGBA。[dirtyRects](https://developer.apple.com/documentation/screencapturekit/scstreamframeinfo/dirtyrects) 只给变化区域。[桌面图像 URL](https://developer.apple.com/documentation/appkit/nsworkspace/desktopimageurl(for:)) 不能说明哪部分仍可见。即使有完美参考图，前台窗口或图标也能与背景同色，420v 还让四个像素共用一对色度值。逐像素匹配缺少独立遮挡证据，不能安全移植 Windows 的做法。

## 离线复跑

`scripts/mac_wallpaper_pixels.py` 只读标准输入，不调用系统采集、不写图像、不输出像素。复跑独立测试无需第三方包。

```sh
python -IB -m unittest discover -s scripts -p test_mac_wallpaper_pixels.py
```

先手工排布两个平面的样本，令图标与壁纸颜色相同，再实现比较。测试发现重叠区域会重复计证，已拒绝。补测了每个亮度或色度字节翻转一位、非零起点、最小色度列、相邻区域反向排列、全黑或变化的对照、奇数和越界矩形、帧长不符。8 项通过。独立副本用 coverage.py 7.18.0 测得核验脚本 67 条语句、28 个分支均覆盖，crapper 最高 8，dryer 在 0.8 无重复，mutator 检出 56/56 个变异。未跑 Cargo、CI 或 Mac 实机。手工样本只验证工具，未证明系统能去除壁纸或改善性能。

## 实机核验路径

1. 使用已正常获准录屏、已解锁、没有敏感内容的专用测试桌面。保持系统配置和图标原状。只在本地测试进程取样，不建立远程会话。未授权、锁屏或系统停止采集时终止实验。不要尝试替代捕获路径。
2. 后续有候选方案时，在相同显示器、缩放、像素尺寸及颜色配置下，依次取普通整屏、候选输出、重新打开的普通整屏各一帧 `Complete`，都在编码前读取。第三帧用于发现桌面变化。对每帧调用现有 `GpuFrame::read_nv12()`，依次将 `Nv12::data()` 接入本机管道，写完关闭。每帧先是 H 行 Y，再是 H/2 行交错 CbCr，每行 W 字节，无头、无行填充。当前版本没有导出帧的生产命令，采样端还需在测试程序实现。不要上传或提交原帧。
3. 在原帧按左上角原点的**输出像素**选四个互不重叠、可见且非全黑的静态区域。分别取裸露壁纸、桌面图标内部、Dock 中不透明的图标内部、应用窗口内容，避开阴影和动画。下例为管道读取端，矩形值按现场替换，参数依次是横坐标、纵坐标、宽、高，均需偶数。工具上限为 4096 × 2160 个像素。

```sh
python -IB scripts/mac_wallpaper_pixels.py 1920 1080 \
  --wallpaper 80 120 64 64 --icon 1810 100 12 12 \
  --dock 940 1024 12 12 --window 640 320 128 64
```

4. 退出码 0 仅表示四处取样符合预期，壁纸区全部为视频黑（Y=16，Cb=Cr=128），其余三区两平面逐字节不变。1 表示候选不符并列出区域。2 表示输入无效或对照不稳定，不能据此评价候选。先用三帧同一静态原图作负对照，应报告壁纸未变黑。重复取样覆盖更多位置，另行检查菜单、透明窗口、图标边缘及未取样位置。
5. 上线前还需分别验证多屏与缩放切换、不同空间、全屏应用、弹窗、动态壁纸、并发会话及重开，核对本机桌面与其他会话不受影响。记录采集耗时、回读开销、编码码率和端到端延迟。若不能确认只处理壁纸，保持不提供开关。将来若已选择隐藏而重开验证失败，应暂停该路画面并明确报错，避免无提示地发出普通整屏。
