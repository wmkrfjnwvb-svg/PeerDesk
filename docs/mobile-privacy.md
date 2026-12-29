# 手机端隐私与权限验收

## 首次使用和撤回

Android 和 iOS 在首启展示本地隐私说明。应用自己的说明使用半透明遮罩和清晰的正文。系统弹窗由操作系统显示，按钮、拒绝方式和显示时机以系统为准。进入应用前，用户可以离线阅读、暂不同意或显式同意。暂不同意会暂停联网，可随时重新选择。只有用户主动打开官网链接才会跳到浏览器。隐私选择不授予任何系统权限。

桌面端官方短信登录窗口可直接打开官网隐私政策。Android 和 iOS 从登录页可查看隐私政策或撤回同意，登录后仍可从设置中访问。撤回需要单独确认，撤回后再次使用联网功能需重新同意。撤回同意不会删除云端账号，管理登录设备和清除记住的密码是独立操作。

官网公开说明位于 [peerdesk.cn/privacy](https://peerdesk.cn/privacy)。运营主体、隐私联系方式、账号注销流程和数据保存期限由官网管理员填写，并在公开页更新。本地离线说明随安装包发布，不会随线上编辑自动更改。若处理目的或范围发生实质变化，更新客户端说明和同意版本，重新取得同意。

## 权限与功能

| 触发动作 | 系统行为 | 取消或拒绝后 |
| --- | --- | --- |
| 短信登录 | 输入手机号，通过阿里云收取验证码，支持系统自动填充，不申请读取短信 | 可切换到自建服务器 |
| 上传、选择或保存文件 | 按用途说明后调起系统选择器，只处理用户选择的文件或目标位置 | 不上传或暂不导出，不申请整个存储空间 |
| Android 共享本机 | 说明可见内容，默认仅观看，通知提供停止入口，每次共享均需系统投屏确认 | 本次共享不启动，仍可连接其他设备 |
| Android 允许远程输入 | 单独展示无障碍用途、读取范围和风险，用户同意后才打开系统设置 | 保持仅观看，可关闭共享 |
| iOS 连接局域网设备 | 首次确有本地网络访问时由系统询问。未启用整库照片、通讯录、定位、麦克风权限 | 更改系统设置后可重试 |

## 登录和回归

macOS 仅在点击「继续登录」后才从钥匙串读取官方续签凭据。其他桌面平台启动时尝试恢复已有会话。手机须先同意隐私说明。未登录、恢复失败或退出登录时，官方服务先显示登录页，禁止从关闭按钮或返回操作进入设备列表。会话有效时自动进入。桌面客户端登录并读取到本机访问设置后，才自动登记本机。Windows 新安装不再提供使用旧密码文件的登录前服务。

登录页可选择自建服务器。保存后使用安装时创建的账号密码登录，验证成功才进入工作区。官方和自建登录互斥。重启保留自建选择，切换服务或退出时清空当前账号设备列表，不影响其他设备。验收时还要检查自建输入中清空、取消、粘贴官方域名和旋转屏幕都不能绕过登录。

官网和各端使用同一手机号计数。按 UTC 自然日统计，北京时间每天 08:00 重置。前两次可直接请求短信，从第三次起先完成图形验证。同一手机号发码间隔至少 10 秒，滚动一分钟最多 3 次、滚动一小时最多 10 次，每个 UTC 自然日最多 20 次。图形码 5 位，2 分钟有效，刷新不发送短信。短信 6 位，5 分钟有效。自建账号不经过官方短信通道。

用测试账号核对三个步骤。检查官网、PC 和手机端都能粘贴带 +86 的手机号，更换号码后不显示上一步输入的验证码。图片右侧的刷新标识和图片共用点击区域。切换深色模式不应触发新的短信请求。将手机旋转到横屏，打开软键盘后确认输入、换图、提交和返回都可用。在小屏上放大字号，检查按钮、错误提示和图片不会压住输入内容。

联调前在官网管理台的“隐私政策”中发布可核实的运营信息，确认宝塔将 `/privacy` 转发给 PeerDeskWeb，未配置时页面会显示测试版说明。保存文字不会执行账号注销或数据清理。

- Android 运行 `cd android && ./gradlew :app:testDebugUnitTest`。PrivacyUiTest 覆盖首次拒绝、再次选择、重启、撤回和仅观看。RemoteControlsUiTest 覆盖短横屏、大字体与取消。ProductStatesUiTest 覆盖发送、换图、改号、深色横屏和 150% 字号。
- iOS 运行 `bash ios/check-layout.sh`，再用 Xcode 跑 iPhone 和 iPad 的 XCTest 与 UI 测试。上线前在签名真机验证拒绝、撤回和文件授权，在 Archive 中复核应用和依赖的 Privacy Report。
- 桌面端使用 `cargo test -p peerdesk --lib gui::account` 及 `cargo test -p peerdesk --lib gui::app::signin::dialog_tests`。模拟账号、验证码和会话，不把真实手机号、凭据、聊天或桌面内容写进用例和报告。
- 在实际投放的市场核对公开政策、SDK 清单、隐私标签、数据安全声明、无障碍服务声明及演示视频。支持注册时还要落实应用内账号删除入口与服务端处理。官网可配置文字不能代替注销操作或数据清理任务。平台和政策要求会更新，提交前需要复核。

## 对照资料

- [Apple 隐私设计](https://developer.apple.com/design/human-interface-guidelines/privacy)、[审核指南 5.1](https://developer.apple.com/app-store/review/guidelines/#privacy)、[本地网络隐私 TN3179](https://developer.apple.com/documentation/technotes/tn3179-understanding-local-network-privacy)、[文档选择器](https://developer.apple.com/documentation/uikit/uidocumentpickerviewcontroller)
- [Android 运行时权限](https://developer.android.com/training/permissions/requesting?hl=zh-cn)、[媒体投影](https://developer.android.com/media/grow/media-projection?hl=zh-cn)、[Google Play 用户数据政策](https://support.google.com/googleplay/android-developer/answer/10144311?hl=zh-Hans)、[无障碍服务 API 声明](https://support.google.com/googleplay/android-developer/answer/10964491?hl=zh-Hans)
- [App 违法违规收集使用个人信息行为认定方法](https://www.cac.gov.cn/2019-12/27/c_1578986455686625.htm)、[常见类型移动互联网应用程序必要个人信息范围规定](https://www.cac.gov.cn/2021-03/22/c_1617990997054277.htm)
