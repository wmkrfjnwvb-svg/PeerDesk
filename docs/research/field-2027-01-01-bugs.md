# 2027-01-01 实测问题：进度和没做完的事

分支 `fix/field-0101`。这里只记重连、认证、采集、设备列表；流畅度由别处分析。

## 1. 重连提示“密码错误”（已改：“同账号票据在每条新连接之前换新”）

- 证据：10:12:55 断线，10:13:08 重连上来，同秒 `会话未建立：密码错误，或被控端需要密码`；10:23:14、12:42:54、12:45:27、12:45:29 同样。
- 根因：同账号短期票据只在点“连接”时取一次，之后每条新连接都拿旧票据。见 `crates/net/src/viewer/credential.rs`。
- 手机的文件、终端和 iOS 会话也会换票据了（iOS 只读过代码，没有编译）。
- 重连最终失败时，桌面窗口原来停在最后一帧（01-02 05:06），现在显示原因和“重试”“重新输入密码”。
- 剩下的风险：被控端超过 105 秒没从账号服务器取到票据时，新票据也不认。日志里是 `why=host_lease_stale`。

## 2. 老 Mac 一直“未连接”、采集超时（已改：“老 Mac 采集不到屏幕”，没有真机验证）

- 上传的日志里没有这次失败的记录，结论来自代码。疑似那台 Mac 是 Intel 机型，系统可能是 macOS 12（按显卡驱动版本推断）。
- “未连接”原来表示“本机没有登记成被控端”，不是没连上服务器。控制别人走另一条连接，所以能控制别人，也说明不了采集是否正常。
- 采集检查失败时，被控端在登记之前就退出，所以别的设备也看不到它。
- 为什么 ScreenCaptureKit 不出画面还没有证实。推测是系统录屏服务 `replayd` 卡住；新版日志会写出停在哪一步、系统版本和架构。
- “改成必须登录”的迁移：这条报错发生在读取服务器登记之前，用户也删过 `~/.config`，所以不是它引起的。重装后还会留下的有钥匙串条目 `PeerDesk / official-device-refresh`、`~/Library/LaunchAgents/org.peerdesk.client.plist` 和系统的权限记录，没看出哪一项会让采集失败。
- 现在可以试：终端执行 `killall -9 replayd`（或者重启），再打开 PeerDesk。不行就装新版，把日志发回来。

## 3. Windows 缺 VCRUNTIME140.dll（已改：“Windows 静态链接 C 运行库”）

静态链接 C 运行库，打包时检查导入表。要在没装过运行库的 Windows 上打开一次确认。

## 4. 设备列表

- 列出自己（已改）：本机没在被控时上报空设备码，服务器认不出哪台是自己。
- 看不到老 Mac：是第 2 条的后果。
- Mac 看 Android 一直离线（没改）：`AccountModel.kt` 的 `refreshWhileActive` 只在手机正在共享并等待连接时上报设备码，平时、连上之后都报空。要改成手机常驻可连，是产品设计的改动。

## 5. 断线（重连部分已改：“断线重连撑过十几秒的断网”）

被控的 Mac（078096）11 次“media feedback timeout”，`收到 UDP 包` 都先变成 0，约 6–8 秒后看门狗断开。

| 断开时间 | 会话开始后 | 之前的 MTU | 下一次连上 |
|---|---|---|---|
| 10:12:55 | 233 秒 | 1400 | 12.9 秒 |
| 10:15:45 | 157 秒 | 1400 | 12.1 秒 |
| 10:17:05 | 68 秒 | 1400 | 47.9 秒 |
| 10:19:15 | 82 秒 | 1400 | 11.7 秒 |
| 10:23:06 | 117 秒 | 1400 | 7.1 秒 |
| 12:45:10 | 222 秒 | 1200 | 17.1 秒 |
| 12:46:48 | 58 秒 | 1200 | 18.7 秒 |
| 12:48:53 | 106 秒 | 1200 | 很久以后 |
| 13:26:27 | 11 秒 | 1400 | 很久以后 |
| 13:49:55 | 265 秒 | 1200 | 17.2 秒 |
| 13:51:05 | 53 秒 | 1200 | 没有 |

- 打洞映射过期：不像。间隔 11–265 秒没有规律，保活每 2 秒一次，断之前包一直很密；10:12 那次是局域网直连，不经过打洞。
- 整台 Mac 的网络断了：最符合。有在线订阅记录的 7 次里，到信令服务器的另一条连接在同一时刻（差 1.3 秒以内）也停了。4 次同时量不到路由器；另外几次路由器还有回应，所以不一定都是 Wi-Fi，也可能是路由器或外网。
- MTU 黑洞：不像。断之前的 6 秒里 MTU 没变，或者已经是最低的 1200。
- 换加密：没有证据。握手正常，没有 TLS 关闭码；空闲 10 秒、保活 2 秒在换加密前后一样。同一次合并带来的短期票据造成了第 1 条，时间上容易混在一起。
- 手机换地址：没有单独查。它解释不了 Mac 到信令服务器的连接同时断。
- 恢复慢、常常没恢复：断线 1 秒后就拨，网络还没好；直连、中继都没回应时还弹窗问中继，不答 60 秒结束；连上了又碰到第 1 条。
- 要做的实验：那台 Mac 控制期间同时 `ping` 路由器和 `ping 1.1.1.1`，Wi-Fi、网线各 10 分钟；再把码率限到 5 Mbps 重复一次，看是不是上行太大引起的。

## 每个问题由哪条测试守着

| 问题 | 测试 |
|---|---|
| 1 重连“密码错误” | net `viewer/credential_tests.rs` 5 条；`relay_consent` 的 `a_relayed_reconnect_gets_a_fresh_ticket_without_asking_again`；mobile `a_tool_opened_with_an_expired_grant_asks_for_a_new_one`；Android `FreshGrantTest`、`MobileToolsUiTest` |
| 1 窗口停在最后一帧 | client `a_session_that_had_a_picture_ends_with_a_reason_and_a_way_forward` |
| 2 老 Mac 采集 | platform `mac_capture` 3 条；client `a_capture_failure_keeps_the_host_reachable_and_recovers`、`host_without_screen_permission_says_why`、`a_capture_failure_is_not_shown_as_disconnected` |
| 3 Windows 运行库 | `scripts/check-windows-imports.py --self-test`，打包时检查真正的程序 |
| 4 设备列表有自己 | client `this_computer_is_never_listed_as_a_peer` |
| 5 断线重连 | client `reconnecting_outlasts_a_short_network_outage`、`server_crash_shows_reconnecting_then_gives_up`；net `reconnecting_does_not_ask_for_an_unreachable_relay` |
| 日志 | net `connlog`、`host/admission`、`viewer/trail`；net `sessionlog` 的 `connection_lines_before_the_window_are_uploaded_too`、`connection_lines_survive_trimming` |

没有测试、只读过代码：换路径以后连不上也照常重试；iOS；真机上的 CGDisplayStream；没装运行库的 Windows。

## 连接状态日志

每行都是 `conn v=1 ev=… key=value`（`crates/net/src/connlog.rs`）。两端用 `link=`（会话号前 8 位）对照，控制端内用 `visit=` 和 `n=`。

| 要回答的问题 | 看哪行 |
|---|---|
| 每次连接走哪条路、各阶段多久 | `ev=dial` |
| 用的哪种凭证、多旧、刚换过没有；控制端看到的结果 | `ev=auth side=controller`、`ev=renew` |
| 被控端为什么不认 | `ev=auth side=host` 的 `why` |
| 重连走到哪一步、为什么 | `ev=state`、`ev=consent` |
| 怎么结束的 | `ev=end`（两端都有，关窗口也有） |
| 用户看到什么 | `ev=ui`（桌面会话窗口、桌面主窗口、Android） |
| 时钟差 | `ev=clock`，`auth`、`register`、`status` 里也带 `skew_ms` |
| 登记断了、恢复了 | `ev=register`、`ev=unregister`、`ev=watch` |
| 设备列表过滤了自己没有 | `ev=devices` |
| Mac 采集 | `ev=start`、`ev=capture_permission`、`ev=capture_try`、`ev=capture` |
| Windows 运行库 | `ev=crt` |
| 每分钟的本机状态 | `ev=status` |

- 被控端的 `why`：`expired_ticket`、`expired_ticket_or_other_account`（对照两端的票据短编号）、`host_lease_stale`、`account_mismatch_or_no_lease`、`wrong_password`、`wrong_security_password`、`rate_limited`、`peer_too_old`。
- 时钟差只作参考：票据是否有效由服务器时间和被控端的单调时钟决定，和两端的系统时钟无关。通道绑定不一致时连 `link` 都对不上。
- 时钟差从账号服务器的 HTTPS 应答里量，误差约半秒到一秒；没登录账号就是 `unknown`。
- 手机上同一件事只写一种行：原来的 `dial_timing`、`phone_reconnect` 已经由 `ev=dial`、`ev=state` 代替；`phone_start`（到第一幅画面的时间线）、`phone_end`（帧数合计，没开始连接就失败的也有）、`phone_event`（网络、温度变化）回答的是别的问题，照留。
- 停在登录页时不登记，`ev=status` 里是 `hosting=0 host_why="停在登录页，还没登录账号"`。
- 上传时，会话窗口以前的连接状态行也带上：最近 400 行，另加每分钟状态最近 60 行。日志太大要掐中间时，这些行照留。

## 只需要写方案的

- Mac 控制 Android 只能看：手机开始共享时 `HostStatus.controls` 就定下来，由 `mobile/src/share.rs` 设成只看；先开辅助功能再开始共享才能操作（读代码推断）。
- Android 没有三种密码方式：现在每次共享生成一次性的设备码和密码。
- “显示所有窗口”“显示桌面”：手机工具条在 `SessionScreen.kt`、`ToolRail.kt`、`ShortcutBar.kt`，可以发 Control+↑ 和 F11；用户可能改过系统快捷键，更稳的是加一个由被控端执行的动作。
