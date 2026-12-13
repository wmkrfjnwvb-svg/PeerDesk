# 02 · Android 首次画面和重连

## 现象与依据

在 `ebabb23` 上先跑[首帧回归测试](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/064623cbc2dff9b5ce0cf189f5afcad78de33eea/android/app/src/test/java/ai/peerdesk/app/FirstPictureTest.kt)的前三项。141 项中只有新增的三项失败。收到 Peer 就有输入权限，重连时旧 Quality 仍在，未收到图片的仅观看会话可以缩放。原来只有[主动切屏](06-android-view.md)会等新画面。会话保留 peer 以区分连接失败和掉线，拿它判断该不该显示桌面会让旧 Surface 提前露出。

核对两条 Android H.264 路径，确认能观察到的边界。

- 多屏核心 `20d96f8` 的 `crates/mobile/src/android/codec.rs` 第 119–135 行仅累计活跃代次成功提交的输出。该版本 `crates/mobile/src/display.rs` 第 298–309 行在本轮首次 present 时发出带代次和宽高的 presented。手机可立即按实际比例布局，不必等每秒统计。
- 较早的核心没有 presented。以 `ebabb23` 为例，[解码器](../../crates/mobile/src/android/codec.rs)的 drain 仅在 release_output_buffer(buffer, true) 成功后计数，零输出返回 None。[控制器](../../crates/net/src/controller.rs)每轮 run_with_input 内将 shown_size 清零（607 行），仅在收到 Ok(Some(picture)) 后赋值（669 行），同一轮事件循环调用 sink.present（692 行），之后统计才可能带正尺寸（970–971 行）。[手机事件队列](../../crates/mobile/src/lib.rs)按序传递 Peer 和 Quality。只接受本轮验证后两个维度均为 1 到 65535 的整数统计。帧率为零也可能只是桌面静止。
- Quality 没有代次，兼容依赖以上顺序和逐轮清零的约定。如果改用异步聚合或沿用上一轮尺寸，必须同步移除该兼容路径或增加代次。两个信号都只能证明提交给 Surface，无法测出显示器实际呈现时间、首帧文字清晰度或 PSNR。此项不改变画质、编码、握手协议或传输耗时。

## 设计与行为

[等待状态](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/064623cbc2dff9b5ce0cf189f5afcad78de33eea/android/app/src/main/java/ai/peerdesk/app/SessionProgress.kt)与[会话界面](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/064623cbc2dff9b5ce0cf189f5afcad78de33eea/android/app/src/main/java/ai/peerdesk/app/SessionScreen.kt)按事件推进。页面保留接收视频的 Surface，用不透明深蓝底、设备图、设备码、蓝色不定进度条和一条可朗读的提示。无进度百分比、倒计时或最短展示时间。短阶段可以跳过。

| 收到的信号 | 用户可见行为 |
| --- | --- |
| 开始访问、重试或接受切屏请求 | 显示连接、重试次数和适用的原因，或切屏提示 |
| 新链路 Connected | 清除旧统计、首帧、权限和输入，提示验证访问权限 |
| 通过验证 Peer | 保存最近设备，等待远程画面或新屏幕画面 |
| 匹配本轮的首帧或上述有效统计 | 移除遮罩，按权限恢复交互。首帧没有统计时单独提示等待统计 |
| 等待时按返回、取消或断开 | 一次即退出等待，停止期间拒绝迟到的事件，沿用核心结束和现有退出超时机制 |

[输入检查](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/064623cbc2dff9b5ce0cf189f5afcad78de33eea/android/app/src/main/java/ai/peerdesk/app/ViewOnly.kt)和遮罩共用 desktopReady。等待期间不挂接触摸层、浏览手势或输入法，不授权外接键盘。主机明确允许且本机未暂停控制才创建新的输入权限。旧按键、旧输入法和旧触摸回调不能借用新权限。正常会话仍需按两次返回才断开。[切屏](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/064623cbc2dff9b5ce0cf189f5afcad78de33eea/android/app/src/main/java/ai/peerdesk/app/Monitors.kt)另需新代次的列表和明确的主机限制，两种仅观看都保留切屏能力。

## 2026-12-13 验收记录

1. 先复现三处失败，再修正权限、首帧和尺寸检查。更新已有切屏及仅观看用例的前置条件，让可操作桌面实际收到图片事件。增加状态顺序、取消、异常尺寸和迟到事件覆盖。
2. 离线使用 Kotlin 2.3.21、Compose 编译插件和本地 Android 类库编译主源码与测试，JUnit 4.13.2 共 144 项全部通过。中英文各 141 条资源，键和格式参数逐个相符。crapper、dryer、mutator 对 Kotlin 均报告没有可分析源码，没有据此声称覆盖率或变异得分。
3. 用缓存的 Paparazzi 依赖单独编译[截图场景](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/064623cbc2dff9b5ce0cf189f5afcad78de33eea/android/app/src/screenshots/java/ai/peerdesk/app/ScreenshotsTest.kt)，补充认证后等首帧、切屏后等新画面两例。未运行截图渲染、Gradle、APK、JNI 或真机测试。
4. 真机仍需核查中英文大字横竖屏、TalkBack 逐阶段播报、刘海与软键盘、重连和切屏时是否出现上一帧、取消时迟到的输出、从 Surface 提交到用户看见画面的间隔。实际清晰度须另用真实桌面和同源参考画面测量。
