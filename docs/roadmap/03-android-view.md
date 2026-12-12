# 03 · Android 会话显示偏好

## 现状与依据

桌面端把使用模式、画质、帧率和分辨率放在观看会话里。手机原有 `SessionScreen` 只能看链路统计、开键盘和操作工具栏。把菜单放在本次远程会话里，可以在换网时及时降档，也能避免把一个设备的设置误用到下一台。

- [桌面画质菜单](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/4d3d80f8ac78a470d83cb7aad644f664857c26f2/crates/client/src/gui/viewer/quality.rs) 区分观看端请求、被控端设置和实际结果。[核心策略](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/4d3d80f8ac78a470d83cb7aad644f664857c26f2/crates/core/src/view_picture.rs) 同时处理模式和画质，受被控端预算约束。手机当前能知道哪些选项可用，不能从一次 JNI 返回推断被控端已经采用哪一档。
- [链路质量](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/4d3d80f8ac78a470d83cb7aad644f664857c26f2/crates/net/src/controller.rs) 的 `LinkQuality` 每秒报告显示帧数和尺寸。面板单列最近画面统计。画面静止时帧率可为零，没有有效尺寸时省去这行。
- [会话事件](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/4d3d80f8ac78a470d83cb7aad644f664857c26f2/crates/net/src/viewer.rs) 中，`Connected` 先于验证成功的 `Peer`。原有 `UiState.connected` 在迁移中保留旧桌面和设备名，不能直接拿它判断新连接是否支持显示控制。
- 界面参考 UI/UX Pro Max 的移动触控目标、失败提示、Compose 主题与无障碍建议。用 [Compose 单选语义](https://developer.android.com/develop/ui/compose/components/radio-button) 让整块选项可以触发和朗读，选中项同时有底色和勾号。

## 交互和数据

有至少一个协商成功的项目时，工具栏键盘左侧显示屏幕图标。窄屏或大字号下，断开按钮改用带文字说明的图标，保留操作区域。面板最大宽度 480 dp，按可用宽度和系统字号排成一到三列。选项最小高度 48 dp。标题和关闭按钮固定，内容可上下滚动，深浅色跟随应用。独立对话框处理返回和触摸，未改动远程输入层或缩放逻辑。

| 组别 | 发给核心的值 | 选择说明 |
| --- | --- | --- |
| 帧率上限 · 1 | 0、30、60、144、240、360 | 0 自动，其他为每秒帧数上限。设计模式最多 30 fps，保留用户给日常模式的选择。 |
| 画质与模式 · 2 | 自动、流畅、高清、超清、原画依次为 0–4，设计模式加 16 | 每次带完整组合。原画仍有损压缩。 |
| 传输尺寸 · 3 | 0 适应屏幕，1 跟随被控端原始，720、1080、1440、2160 为上限 | 只调整传输画面，不改变远程显示器分辨率。 |

`Connected` 和 `Reconnecting` 清掉显示能力，保留本次会话选择。`Peer` 开始一轮空能力，之后按 `display` 的三个布尔值更新快照。缺字段、类型错误、旧端没有公告均不开放对应项目。用户点击时由 [DisplayPreferences.kt](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/4d3d80f8ac78a470d83cb7aad644f664857c26f2/android/app/src/main/java/ai/peerdesk/app/DisplayPreferences.kt) 再核对能力。核心拒绝时，保留此前选择并在对应行下提示失败，可再次点击重试。核心接收请求后才更新勾选，重连重发由核心负责。结束会话清空选择，不写本地存储。

## 2026-12-12 实施与验证记录

1. 核对桌面菜单、核心策略、事件顺序、现有鉴权与触摸层。先加六个回归测试，确认缺少显示事件和请求入口时编译失败。
2. 增加事件解析、每次连接的能力状态、会话选择和 JNI 声明。验证严格布尔解析、验证前拒绝、迁移清能力且保留偏好、各档上限及回到自动、模式与画质配对、核心拒绝保留原值。
3. 加入工具栏入口和面板，调整窄屏布局与失败位置。用本地 Kotlin 2.3.21、Compose 插件和 Android 类库离线编译主源码、测试源码，JUnit 126 项全部通过。核对 21 对中英文资源和格式占位符，`git diff --check` 通过。
4. 补充 Paparazzi 的工具栏和显示偏好样例。当前验证范围不含 Gradle、截图渲染、APK、JNI 动态加载或真机操作。后续设备验收需覆盖横竖屏、大字、TalkBack、返回键关闭面板、重连到旧端和切档后的真实统计。
