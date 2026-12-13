# 08 仅观看交接 · 2026-12-13

**独立候选，暂不合入。** 从 `v1-codex` 的 `dcc89f41` 切出 [v1-codex-accept-view](https://github.com/wmkrfjnwvb-svg/PeerDesk/tree/v1-codex-accept-view)，本轮代码固定在 [fc284b47](https://github.com/wmkrfjnwvb-svg/PeerDesk/tree/fc284b478e535b7d65fe229d19180d4e27d8eb00)。它没有带入历史修复。先完成[主线历史验收](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/v1-codex/docs/roadmap/00-historical-acceptance.md)，再单独验收 08。现有桌面测试包不含本候选。

## 两种开关分别管什么

|入口|作用范围|重新连接后|
|---|---|---|
|控制端的「仅观看」|只暂停本窗口的输入和双向剪贴板。切换时释放已按下的键鼠，舍弃在途读取和暂停期间的复制内容。其他窗口照常工作|保留本窗口选择。恢复时不补发旧事件|
|被控端「设置 → 这台电脑 → 只允许别人观看这台电脑」|当前桌面应用的入站连接。用户确认后断开旧连接，限制新会话。保留画面和必要反馈，拒绝输入、剪贴板、文件、终端、声音和电源操作|仍需认证。被控端强制限制优先，控制端不能解除。旧版即使显示工具入口也无法执行|

运行独立无人值守服务时，桌面开关不可用。另起的 CLI 监听独立配置。只想临时避免误操作可用本地开关，向他人开放观看须在实际提供连接的被控端限制权限。屏幕上已有的敏感信息仍然可见。

## 从代码接手

- `37d54275`、`53e74287` 接入[桌面窗口暂停](08-view-only.md)。先看 `crates/client/src/gui/session/{view_mode,view_clipboard}.rs`。
- `be432946`、`8ee39eea` 接入[被控端限制与手测步骤](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/fc284b478e535b7d65fe229d19180d4e27d8eb00/docs/roadmap/08-host-view-only.md)。检查 `gui/host_view_only.rs`、`crates/core/src/proto.rs` 和 `crates/net/src/{host,controller}.rs`。只读标记 `0x11` 由被控端在认证后的 Accept 给出。输入和工具流还须在被控端拒绝。
- `5980e7c9` 覆盖旧端、排队输入与文件回环，修正剪贴板写入版本及恢复同步。重点保留 `crates/net/tests/quiet.rs` 和剪贴板读写竞态测试。
- `fc284b47` 接入[Android](08-android-view.md) 和 [iOS](08-ios-view.md)。`crates/mobile/src/permission.rs` 按本轮连接串行处理权限和输入。握手未完成时禁止输入，换路不沿用上一次的授权。手势、软键盘和工具按钮必须遵循同一限制。较早专题以当时实验分支为准。

## 独立分支实测

|检查|结果|判断|
|---|---|---|
|Linux 覆盖率脚本，E2E 另测|2,289 通过，5 失败，18 忽略。91,748 行中 831 行未执行，行覆盖率 99.09%|达到行覆盖率要求，5 条升档断言仍失败|
|默认 release E2E|140 通过，4 失败，8 忽略|微软轨迹 1、WAN 首图 2、静止画质 1。与修复前对照的失败项一致|
|真实 H.264 回放，12 条轨迹各 12 个种子|对修复前 144 场指纹全部相同，零新增退化。对冻结基线仍有 110 场、798 项退化|两次比较分别保留，严格验收未通过|
|移动端|Android 单测和 Paparazzi 截图核验通过，Rust 移动端定向测试通过|iOS 原生构建、真机输入与跨版本互通仍需验证|

取本页所在提交的 [修复前回放](evidence/2026-12-13/pre-fix.csv) 和 [08 回放](evidence/2026-12-13/view.csv)，在仓库根目录分别执行。第二条命令当前应返回非零。原始对照取自桌面包 `15ba745`，其 ms144 输入和执行路径与 `dcc89f41` 一致。

```sh
d=docs/roadmap/evidence/2026-12-13
python3 -I scripts/paired-compare.py "$d/pre-fix.csv" "$d/view.csv" --strict
python3 -I scripts/paired-compare.py crates/e2e/bench/ms144/baseline.csv "$d/view.csv" --strict
```

## 主线通过后的单项验收

1. 基于通过全部门槛的主线新建验收分支。用 `git diff --name-only dcc89f41 fc284b47` 核对文件。历史修复的 `3d552ee3` 已抽取部分通用测试，两个候选有 20 个共同改动文件。逐个检查剪贴板返回值、网络两端授权、文件回环、移动端测试与 UI 资源，保留两边独有的断言，避免整文件覆盖。
2. 复跑覆盖率脚本、默认 release E2E、144 场严格双比较及原有专项仿真。新增比较对象为实际通过的合入前主线。另跑 `cargo test --locked -p peerdesk-core --test compat` 和 `cargo test --locked -p peerdesk-net --test quiet`。
3. 桌面双窗口按住修饰键切换、快速暂停恢复、复制后重连，检查无卡键、无迟到的复制或上传。被控端分别测试取消、确认、关闭监听与旧端连接。手机分别用临时密码连接、按住拖动时切换、网络中断再重连，核对权限未确认前无输入，受限后仍能缩放查看。
4. 分开记录本地、跨系统真机和新旧版本结果。任一指标下降或任一受限操作可执行，继续保留分支，停止合入。候选尚未进入主线，无需回退主线代码。
