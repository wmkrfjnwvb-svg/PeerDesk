# 桌面浮动助手按被控设备记忆

范围为 03 帧率、04 画质和 05 分辨率。以下代码在 `v1-codex-desktop-round2` 的实验快照中。桌面单独合并版 `78d83efe` 不含这些改动。

## 研究与取舍

同一台控制电脑可能连接高刷工作站和低配远端。全局选择会把上一台设备的偏好带到下一台。设备名可重复，地址会变化，中继和直连也会切换。选择已通过认证的对端身份作为索引。用户仍经原有认证流程连接，不需要输入设备指纹。

请求帧率、被控端可提供的帧率与实际显示帧率是三个量。[手选高刷回放](03-frame-replay.md)会受周期截断、定时器唤醒与源节奏影响。[解码反馈实测](00-receiver-loop.md)还表明按请求速率发送不能保证相同速率显示。助手应单列实际值和限制来源，自动档不扩大旧上限。

## 数据和交互

1. 连接完成后，[身份转换](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/9948cc4/crates/net/src/identity.rs)对认证身份做带用途前缀的 SHA-256 摘要。没有有效身份时只保留当前会话的选择。切换设备时先清空旧状态，同设备换路保留选择。
2. [本地记录](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/9948cc4/crates/client/src/gui/display_preferences.rs)只存版本、帧率、画质和分辨率，不保存显示器编号、控制权限、窗口缩放、对端能力和实际回报。文件损坏时恢复默认，写入失败标为未保存。全部恢复默认时清理当前设备记录。
3. [浮动助手](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/32906ced/crates/client/src/gui/viewer/options.rs)在展开和收起入口操作同一份选择。旧弹层不能将操作写给新设备。只发送双方支持的请求，不用实际降档结果覆盖用户选择。
4. 被控端综合本机许可、源帧率、编码能力、网络、CPU 和设计模式限制。[内核候选](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/9948cc4)将可选峰值与自动目标拆开。主机调度和硬编重配尚未打通，设置菜单显示 360 不代表实显 360 fps。

## 证据和待办

|快照|已验证|下一步|
|---|---|---|
|[32906ced](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/32906ced)、[ecd9099b](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/ecd9099b)|桌面定向测试 55 项通过。帧率选择已移至浮动助手，历史本机限帧只留恢复自动入口|核对旧版主机画质入口的迁移，避免两套画质选择并存。验证切路、重连、清理与只读设备|
|[9948cc4](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/9948cc4)|核心库 610 项通过、1 项忽略|接入真实源调度后，逐档核查高刷、软硬编码切换、限速恢复与默认结果不变|
|[手机内核](03-mobile-core.md)、[Android](03-android-per-peer.md)、[iOS](03-ios-per-peer.md)|原生偏好和内核分别有离线验证|联调认证后的设备键、能力降级和首图前输入保护，分别完成真机截图及交互|

## 手测记录要求

用两台同名设备 A、B。A 设为 144 fps、高清和 720p，B 保持自动。按 A → B → A 重连，核对 B 不继承 A，A 恢复原选择。分别在弹层打开时切换设备、直连切中继、对端能力变少、重启控制端、写入失败、恢复默认、移除设备后再连接。记录请求、协商结果、实际帧率、发送字节、P10 画质和 P95 延迟。设备只用代号，不保存真实身份、地址或凭据。
