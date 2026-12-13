# 03 至 05 · Android 浮动助手按被控设备记忆

## 研究与取舍

[原方案](03-android-view.md)只在访问期间保存请求，结束后恢复默认值。认证成功的 Peer 之前只有系统类型和名称，两台同名电脑会得到完全相同的对象。设备码和服务器地址用于找到设备，不能据此判断设备身份。最近访问列表的增删、设备改名都不应改变偏好归属。

手机核心按连接逐项公告帧率、画质和传输分辨率的能力，同一次访问重新协商链路时核心会保留已接收的请求。Android 先等鉴权，再随能力公告逐项恢复。这样可以在第一幅图提交前发出可用的请求，不用等用户打开菜单。核心接受并不保证被控端采用，助手仍另列最近采样的尺寸和帧率。

## 入口和边界

- [会话工具栏](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/2c3265c/android/app/src/main/java/ai/peerdesk/app/SessionScreen.kt)展开或收起时，均可点蓝色齿轮进入[浮动助手](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/2c3265c/android/app/src/main/java/ai/peerdesk/app/DisplayPanel.kt)。标题下显示本次设备名，保留独立弹窗、48 dp 操作区、选择语义、滚动和中英文提示。没有全局开关。
- [身份和存储](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/2c3265c/android/app/src/main/java/ai/peerdesk/app/DisplayMemory.kt)仅消费手机核心在认证成功的 peer 事件中发来的可选 display_key。约定为 64 个小写十六进制字符，由核心负责认证和派生。缺失或格式异常时只在本次会话使用。Connected、IP、设备码、名称和密码都不能作偏好索引。索引在事件字符串中隐藏。独立的应用私有 SharedPreferences 文件 peerdesk-display-v1 只保存该索引和四个枚举码，应用清单已禁用备份。
- [请求逻辑](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/2c3265c/android/app/src/main/java/ai/peerdesk/app/DisplayPreferences.kt)区分本地记忆和核心已接收的选择。帧率、画质与模式、分辨率分三组，每次只改成功的组。画质与模式始终成对提交。旧端缺少的选项不显示，调整其他项不会覆盖它们。重复公告不重复发送，恢复失败保留原记录并提示。点击时重新核对打开助手时的 Peer 实例和当前能力，过期回调无权写入。
- “画面设置恢复自动”只作用于当前设备。已开放的组恢复默认请求，未开放的组清理本地记忆，拒绝的组保留以便重试。全部默认时删除此条偏好。仅观看、鼠标、键盘、切屏和凭据没有并入显示偏好。

## 2026-12-13 验证记录

1. 在 `064623c` 上单跑[同名设备测试](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/2c3265c/android/app/src/test/java/ai/peerdesk/app/DisplayMemoryTest.kt)，两个不同的认证摘要都解析为 Peer(os=Windows, name=Desk)，断言失败。
2. 引入认证键和独立存储，按能力恢复并接入助手。用内存存储替身验证不同设备交替、改名重开、旧端无键、能力分批、恢复失败、画质和模式配对、部分重置及坏数据。首次离线回归 151 项通过。随后补查旧端清除、未认证写入和过期助手。
3. Kotlin 2.3.21 与 Compose 插件离线编译主源码及测试，JUnit 4.13.2 共 152 项通过。另用缓存的 Paparazzi 依赖编译截图场景。145 对中英文资源键和占位符一致，git diff --check 通过。crapper、dryer、mutator 均未识别 Kotlin 源文件。
4. 本分支只实现 Android 端。跨访问记忆依赖配套核心提供认证后的 display_key。未运行 Gradle、APK、截图渲染或真机 JNI。仍需在两台真实被控设备间切换、重启应用，验证本地落盘、老版本兼容、系统大字和 TalkBack。
