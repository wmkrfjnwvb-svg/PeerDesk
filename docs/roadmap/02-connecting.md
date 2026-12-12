# 02 观看窗口的连接进度

## 研究

用户打开远程桌面后，需要知道正在连哪台设备、连接到了哪一步，失败后能否重试。原窗口从开始拨号到收到画面都写“等待第一帧画面”。自动重连时还会在旧桌面上叠加提示。旧纹理存在时，结束原因和重试按钮也可能被画面分支挡住。

查阅桌面端以下实现，确定哪些事实可以显示。

- [中继策略](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/c89b12ce10e628ff3d885266153400b715c6f974/crates/client/src/gui/relay.rs) 的 `plan` 会把“打不通时不用中继”落实为只许直连。实际拨号策略可能与表单目标不同。
- [访问流程](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/c89b12ce10e628ff3d885266153400b715c6f974/crates/net/src/viewer.rs) 的 `one_session` 在传输连接建立后发出 `Connected`，这时已知直连或中继。拨号期间没有每个候选路径的进度事件。
- [控制端会话](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/c89b12ce10e628ff3d885266153400b715c6f974/crates/net/src/controller.rs) 在握手和显示器选择完成后才通知 `EstablishedHook`，由访问流程发出 `Peer`。收到这条事件时可能还没有解码出画面。老版本可以传空设备名，不能依据名字是否为空判断握手成功。
- [界面会话](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/c89b12ce10e628ff3d885266153400b715c6f974/crates/client/src/gui/session.rs) 的事件队列和待绘帧槽各自独立。自动重连和换路径沿用同一个帧槽。仅清窗口纹理可能再次取到旧帧，收事件后无条件清空帧槽又可能删掉新连接首帧。
- [首图实验](02-first-frame.md) 用同一张 1440×900 合成桌面测得，起步 1 Mbps 下半尺寸首帧的亮度 PSNR 为 16.683 dB。连接动画无法改善这一指标。实验要求的清晰度、首帧耗时和模糊时间仍需独立验证。

## 设计

| 可观察的条件 | 观看窗口 |
| --- | --- |
| 设备码或指纹，实际策略为自动，路径尚未确定 | 正在选择连接路径 |
| 地址直连或指定路径 | 正在连接 |
| 已收到 `Connected`，尚未收到 `Peer` | 正在建立安全会话，副标题标明直连或中继 |
| 已收到 `Peer`，尚无可绘画面 | 正在等待首帧画面，沿用实际路径和设备名 |
| 当前连接有可绘画面 | 同次界面刷新直接显示，恢复原有工具栏及仅观看限制 |
| `Reconnecting` | 清屏，显示后台报告的重试次数和已有原因提示 |
| `SwitchFailed` | 继续使用原连接和画面，保留原有换路失败提示 |
| `Notice` 或 `Ended` | 清屏，显示原有失败原因、解决办法、复制详情和可用的重试入口 |

[等待界面](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/c89b12ce10e628ff3d885266153400b715c6f974/crates/client/src/gui/viewer/connecting.rs) 使用现有浅色和深色主题。连接线上的点只表示正在等待，不估算完成比例或路径延迟。窗口高度不足 320 逻辑像素时省略装饰图。中继确认框出现时保留原来的选择、倒计时和 Esc 行为。取消走关窗流程，有进行中的文件传输时仍让用户选择如何处理。未新增全局按键处理。

[观看窗口](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/c89b12ce10e628ff3d885266153400b715c6f974/crates/client/src/gui/viewer.rs) 和帧槽各自按同一队列中的 `Connected` 次数编号。后台在发送事件前先递增编号并清旧帧，界面收到事件后切换编号。取帧时在已有的短锁内比较编号，不匹配则把新画面留给下一次重绘。手动重试和切屏创建新句柄，编号重新起算。窗口同时清除 RGB 纹理、NV12 待上传及软件回退状态和旧输入状态。没有逐帧拷贝、等待动画结束的定时器或解码线程上的界面调用。

## 工作记录和验证

2026-12-12，`v1-codex-connecting` 的代码提交为 `c89b12ce10e628ff3d885266153400b715c6f974`，基于 `2afc086`。先写中英文状态和重连帧隔离测试，再接入观看窗口。补充了真实回环直连以及中继升级直连时的连接编号断言。

本次通过改动文件的 `rustfmt --check`、`git diff --cached --check` 和 3 项隔离小测。小测使用 `rustc --test` 抽取实际状态文案、帧槽代码及单测，外围网络和图片类型用最小替身。验证了自动选路与普通连接的区分、握手前后及重试文案、旧帧失效且新首帧只取一次。尚未在该工作树执行 Cargo、真实 QUIC 回环、图形窗口或字库检查。

集成后重点复测以下项目。

1. 在 `peerdesk` 库测试中运行 `gui::viewer::connecting`、`reconnect_discards_old_frame_without_consuming_new_first_frame`、`view_a_host_send_input_and_get_kicked` 和 `relay_session_upgrades_to_direct`。再检查换路失败留在原会话、断线重试耗尽、切屏目标消失三个场景。
2. 检查中英文、深浅主题、320×240 窗口和长设备名。检查等待时取消、中继询问时 Esc、失败后重试及复制详情、文件传输期间关窗确认。
3. 检查同一轮刷新收到多个连接事件、旧 RGB 或 NV12 已显示时断线、手动重试及切屏。失败和重连阶段都不应出现旧画面。首帧之前不应向远端转发键鼠，正常观看时 F12 和远程快捷键仍应可用。
4. 另行测量首帧到屏和清晰度。本改动不变更传输、编解码或首图放行标准，不能保证第一幅可绘画面已经清晰，也不以等待时长推断清晰度。
