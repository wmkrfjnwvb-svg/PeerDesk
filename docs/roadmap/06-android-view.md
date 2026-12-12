# 06 · Android 切换远程屏幕

## 依据

[网络层握手](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/05a525b4a86245368aaaf4a6deabaa074757521f/crates/net/src/monitors.rs)在双方协商后传递 2 至 16 个屏幕。序号只对本次快照有效，另一块屏幕可能恰好有相同的尺寸和坐标。桌面端的[显示器菜单](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/05a525b4a86245368aaaf4a6deabaa074757521f/crates/client/src/gui/viewer/monitor_map.rs)用编号、桌面位置和像素尺寸帮助辨认。手机沿用这些信息。设备名称和屏幕身份摘要留在核心，菜单只交回代次和序号。

[控制端统计](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/05a525b4a86245368aaaf4a6deabaa074757521f/crates/net/src/controller.rs)在每轮连接开始时将画面尺寸置零，解出画面后才更新。一次握手成功无法证明显示面已经出现新屏幕内容。手机优先等新一轮首帧提交事件，同时兼容同一有序事件队列里验证后报来的正尺寸统计。

## 界面与交接

- 沿用会话设置入口，主屏编号为 1。默认收起屏幕列表，展开后整行可选。每行至少 48 dp 高，选中同时使用勾号和单选语义。负坐标照常显示，文字可折行，沿用中英文、深浅色和纵向滚动。
- [事件解析和状态转换](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/05a525b4a86245368aaaf4a6deabaa074757521f/android/app/src/main/java/ai/peerdesk/app/Monitors.kt)按本轮 Connected 的正整数代次接收一张匹配列表。缺字段、小数、无效尺寸、超出范围的项或序号均拒绝整表，避免错位。无代次的老版本仍能连接。Peer 验证之前无法选择。手机暂停控制及对方强制仅观看均保留切屏。
- 点击时重新核对代次、序号及当前屏幕。核心拒绝时保留选择，就地提示重试。核心接受后立即作废旧输入和显示能力，清空旧统计，缩放回到适应屏幕，遮盖原画面，提供断开按钮。保留本次会话的显示偏好和本地仅观看选择。
- 切换期间只接受代次更大的新列表。等权限明确、Peer 验证完成、相同代次的 presented 首帧或新一轮正尺寸 Quality 到达后才揭开遮罩。屏幕以本轮 active 为准，允许重连时重新排序。恢复输入仍遵守 [08 项](08-android-view.md)的限制。首次提交只提供显示比例，面板统计继续使用真实 Quality。

## 2026-12-12 工作记录

1. 核对桌面列表、握手与显示尺寸来源，先写[回归测试](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/05a525b4a86245368aaaf4a6deabaa074757521f/android/app/src/test/java/ai/peerdesk/app/MonitorTest.kt)。确认原版本缺少列表和首帧事件，测试编译失败。
2. 增加事件、JNI 声明及切换流程，按单线程离线编译主源码和测试。JUnit 138 项通过，新增六项覆盖异常列表、精确 64 位代次、过期操作、切换隔离、首帧验证、两种仅观看。
3. 接入可收起的屏幕选择、失败提示与切换遮罩。检查七对中英文资源和占位符，补充截图场景。主界面重新离线编译通过，138 项单测均通过。
4. 未执行 Gradle、APK、截图渲染、JNI 动态加载或真机操作。设备验收还需核查真屏幕切换时的遮罩与输入恢复、镜像屏、显示器拔插、横屏大字号和 TalkBack。
