# 08 · Android 仅观看

## 调研与设计

桌面端将[本地暂停](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/69076a9c768562f7fcefe3c59da43e926c51d9ad/crates/client/src/gui/session/view_mode.rs)和[对方强制观看](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/69076a9c768562f7fcefe3c59da43e926c51d9ad/crates/client/src/gui/viewer.rs)分开。手机同样保留这两项独立状态。[控制端握手](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/69076a9c768562f7fcefe3c59da43e926c51d9ad/crates/net/src/controller.rs)先通知被控端权限，再报告已通过验证。迁移时还会保留上次的画面和设备名，不能据此提前允许操作。

沿用 [03 项](03-android-view.md)的面板，入口改为“会话设置”。即使被控端不支持调画质，本地开关仍可用。开关整行可点，沿用深浅主题和纵向滚动。暂停后工具栏提示恢复入口，隐藏软键盘按钮和鼠标。被控端强制仅观看时，用锁和解释取代开关。未知权限显示等待提示。两种观看模式都可缩放、平移、调整已协商的画面选项和断开。

| 输入条件 | 本机行为 |
| --- | --- |
| 新连接、重连、尚未收到当前连接的 Peer | 清除旧输入权限及被控端限制记录，保留本次会话的本地偏好 |
| 收到 view_only 但 restricted 缺失或非布尔值 | 未知，暂停远程输入 |
| 对方只允许观看 | 本机无法恢复控制，保留此前本地偏好 |
| 已验证且对方允许控制 | 本地开关决定是否发送输入。核心拒绝切换时保留原状态并提示重试 |
| 会话结束 | 清除本地偏好、限制和输入状态 |

## 旧操作如何失效

- [输入状态](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/69076a9c768562f7fcefe3c59da43e926c51d9ad/android/app/src/main/java/ai/peerdesk/app/ViewOnly.kt)以一次连续控制期为界。每次恢复都分配新的 `InputGrant` 实例和快捷键状态。核对回调携带的实例，防止旧输入法提交、长按计时器和延迟触摸越过重连。外接键盘按 [KeyEvent.getDownTime](https://developer.android.com/reference/android/view/KeyEvent#getDownTime()) 与本次控制开始的系统运行时间比较，丢弃旧长按和抬键。
- [会话界面](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/69076a9c768562f7fcefe3c59da43e926c51d9ad/android/app/src/main/java/ai/peerdesk/app/SessionScreen.kt)在权限变化时销毁触摸分发器和输入连接，收起软键盘。仅观看使用 Compose 的 `detectTransformGestures` 调整本地画面，绕开远程点击、滚轮、长按和虚拟鼠标。底层画面 Surface 保持挂载。
- [会话管理](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/69076a9c768562f7fcefe3c59da43e926c51d9ad/android/app/src/main/java/ai/peerdesk/app/PeerDeskViewModel.kt)在切换时清空按键、点击指示、输入位置及键盘偏移，禁止布局变化触发的远端指针定位。输入和权限切换串行处理。JNI 只提交一次，避免状态流重试导致重复调用。远端释放按键及最终拦截由核心负责。

## 2026-12-12 实施记录

1. 核对握手、桌面端限制、Android 触摸层及输入法提交路径。先写六个[回归测试](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/69076a9c768562f7fcefe3c59da43e926c51d9ad/android/app/src/test/java/ai/peerdesk/app/ViewOnlyTest.kt)，确认缺少权限事件和状态转换时编译失败。
2. 接入 `Native.viewOnly` 声明、事件解析、输入隔离和本地浏览。离线 Kotlin 编译通过，JUnit 132 项通过。新增覆盖严格布尔解析、强制限制、失败重试、跨控制期回调、迁移保留本机偏好、缩放平移。
3. 复用会话面板，更新双语提示和截图场景。重新离线编译主源码和单元测试，132 项通过。核对 29 对会话设置资源、引用和占位符，检查差异格式。
4. 本轮未执行 Gradle、截图渲染、APK、JNI 动态加载和真机操作。实机需复测输入法组合文字未提交时切换、按住鼠标或外接键盘时切网、重连到强制仅观看的设备，以及深色大字号和 TalkBack。
