# PeerDesk 当前分支

开发、集成和测试包使用 **`v1-codex`**。开始工作前先核对 `origin/v1-codex` 和[开发交接](HANDOFF.md)。

|分支|用途|
|---|---|
|[`main`](https://github.com/wmkrfjnwvb-svg/PeerDesk/tree/main)|仓库默认分支，保留初始代码|
|[`dev`](https://github.com/wmkrfjnwvb-svg/PeerDesk/tree/dev)|早期开发与研究，供查阅清晰度、延迟和单窗口方案|
|[`v1`](https://github.com/wmkrfjnwvb-svg/PeerDesk/tree/v1)|2026-12-16 从 `63331270` 快进合入 `v1-codex` 的 `3c473c83`。后续开发仍从 `v1-codex` 开始|
|[`v1-codex`](https://github.com/wmkrfjnwvb-svg/PeerDesk/tree/v1-codex)|开发与回归基准，见[144 场复验](../crates/e2e/bench/ms144/README.md)。P0.3 已合入[测试版 451261a8](roadmap/build-451261a.md)|

按功能查[集成状态与手测步骤](roadmap/integration.md)。复验时以对应测试包的源码提交和输入为准。
