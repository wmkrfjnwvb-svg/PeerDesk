# 云白客户端

本轮沿用从 `1baa257b` 创建的 `redesign/peerdesk-ui` 分支。桌面端用 egui，Android 用 Compose，iOS 用 SwiftUI 和 UIKit。设计稿中的设备、文件、命令和网络质量样例仅用于测试。实际功能使用设备簿、原生会话和对端授权。两个官网不在这次客户端改动中。

## 主要入口

| 场景 | 操作与预期 |
|---|---|
| 桌面首页 | 左侧导航切页，底栏提供本机访问。主输入框支持设备码、地址和已保存的设备名称。选择同名结果时先核对设备码，选中仅回填目标。|
| 设备簿 | 在列表和网格间切换。分组、收藏、筛选和快捷操作使用同一份设备记录。首页移除历史不删除保存的设备。|
| 设置 | 分组标签在顶部。切换浅色、深色或跟随系统，检查减少动态效果和系统授权入口。|
| 远控 | 拖动工具栏的点阵，收起后可拖到四边。点击信号格打开连接详情，P2P 优先。只有当前连接支持换线时才允许切换，状态以会话返回为准。|
| 手机远控 | 窄屏可滑动工具区，信号格和收起按钮位置固定。检查旋转、软键盘、刘海、底部安全区及工具栏靠底时详情向上展开。|
| 文件 | 桌面使用本机和远端双栏，窄屏保留两端的操作入口。手机竖屏切换两端，横屏空间足够时并排显示。上传、下载和创建目录沿用会话权限与冲突处理。|
| 终端 | 光标在终端内，直接输入并回车。桌面用 Ctrl+Shift+F 或 macOS 的 ⌘F 查找，Esc 返回终端。手机保留扩展键和隐藏输入。|

## 复核

从仓库根目录执行相应命令。桌面交互测试使用隔离目录和测试设备。完整回归还会检查凭据目录的属主和权限，应在正常的 Linux 用户环境运行。

```sh
bash scripts/ui-e2e.sh desktop
cargo test --locked -p peerdesk --lib gui:: -- --test-threads=1
cargo test --locked -p peerdesk-net --test terminal
cargo test --locked -p peerdesk-mobile
cargo fmt --all -- --check
cargo clippy --locked -p peerdesk -p peerdesk-mobile --lib --tests -- -D warnings
(cd android && ./gradlew :app:testDebugUnitTest :app:lintDebug :app:assembleDebug)
```

iOS 按 [iOS 构建说明](../ios/README.md) 准备 Apple SDK 和原生库，再在 macOS 使用 `bash scripts/ui-e2e.sh ios`。Android 交付前需核对安装包中的原生库。两端都要在真实设备复测中文输入法、软键盘收放、横竖屏切换、断线恢复、只读权限、切换线路和文件传输。

## 设计适配

- 系统文件选择器、权限提示、键盘和字体渲染遵循平台行为。移动端沿用现有单会话能力，切换工具会显示确认，避免悄悄中断远控。
- 客户端没有从对端获取可靠的剩余磁盘容量，也没有传输暂停协议。界面不展示模拟容量或无效的暂停按钮。
- 远程设备示意图随客户端分发。它们是通用插画，见[素材声明](../THIRD_PARTY_NOTICES.md)。
