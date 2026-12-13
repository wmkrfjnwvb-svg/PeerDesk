# 主线历史修复交接 · 2026-12-13

**原来失败的 9 项在候选上已通过，严格验收仍未通过。** 代码在 [v1-codex-accept-green-combined](https://github.com/wmkrfjnwvb-svg/PeerDesk/tree/v1-codex-accept-green-combined)，复验版本 [908b0e90](https://github.com/wmkrfjnwvb-svg/PeerDesk/tree/908b0e90de3b900e484c18c11eed11b8549ed03c)，基于 `v1-codex` 的 `dcc89f41`。主线本轮只收文档和测量记录。候选没有合入 [08 仅观看](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/3b64377a2d308bf61aeb7e989b115f5ce1388b92/docs/roadmap/08-acceptance.md)。接手时请直接使用合并候选，避免重复摘取下表中的提交。

## 哪些分支要保留

|分支|代码提交|用途与去向|
|---|---|---|
|v1-codex-accept-green|`cf5c6d35`|已进候选。区分整帧回执与控制确认，约束升档证据。首帧在发送前回解核验亮度，按交付节奏发送，修复静止文字残留。[原始失败和首图实测](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/908b0e90de3b900e484c18c11eed11b8549ed03c/docs/roadmap/00-historical-green.md) · [窄带与 75 场](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/908b0e90de3b900e484c18c11eed11b8549ed03c/docs/roadmap/00-startup-service.md)|
|v1-codex-accept-green-reference|`01f57c20`|已进候选。根据原片和校验片实发记录，找出阻塞 H.264 解码的参考帧|
|v1-codex-accept-green-timeout|`a054ea9b`|已进候选。预估下一轮反馈和修复包的到达时刻。过期参考帧不抢占接收端的当前请求。[六场反例及修复](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/908b0e90de3b900e484c18c11eed11b8549ed03c/docs/roadmap/00-loss-chain.md)|
|v1-codex-accept-green-coverage|`3d552ee3`|已进候选。补充通用剪贴板、文件、移动端和真实 H.264 回环测试。复用了 08 的部分通用测试，保留主线接口与权限行为。[覆盖率历史](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/908b0e90de3b900e484c18c11eed11b8549ed03c/docs/roadmap/00-historical-coverage.md)|
|v1-codex-accept-green-probe|`5a347691`|独立探测实验，逐项比较未过，未纳入候选。仅供定位和对照|
|v1-codex-accept-green-combined|`908b0e90`|上述四条已纳入分支的共同复验点。保留全部分支，暂不合入开发主线|

主要代码在 `crates/core/src/media.rs`、同目录 `media/{first_flight,early_reports,reference_pair,timeout_repair}.rs` 和 `crates/media/src/verified_idr.rs`。发送端只能读协议反馈和本地测量，不能读仿真轨迹的未来带宽或丢包。

## 同一个代码版本上测了什么

Linux x86_64 本地运行。覆盖率和发行测试有重叠，不能相加。以下结果都属于 `908b0e90`。

|检查|实测|结论|
|---|---|---|
|原覆盖率脚本，E2E 单列|2,312 通过，0 失败，17 忽略。92,816 行中未执行 916 行，行覆盖率 99.0131%|达到 99% 门槛。沿用仓库原有排除项|
|发行版核心库、媒体库、6 个 E2E 目标|593 + 314 + 14 = 921 通过，0 失败，1 个手动测量项忽略|原 5 项升档、2 项 WAN 首图、1 项静止回解和 1 项微软轨迹全部通过。完整默认 E2E 仍待在此版本复跑|
|软件 H.264，12 条固定轨迹各 12 个种子|对[修复前快照](evidence/2026-12-13/pre-fix.csv)逐项比较，144 场无新增退化|仅 `ms-02560` 的种子 1、3 改变指纹，其余 142 场指纹一致|
|同一份[候选结果](evidence/2026-12-13/combined.csv)对[冻结基线](../../crates/e2e/bench/ms144/baseline.csv)|110 场、795 项低于基线。修复前是 110 场、798 项|**未通过**。不得替换基线、删除样本、放宽门槛或以均值抵消单项下降|

`ms-02560` 的 12 次重放中，冻结总数从 8 降至 6，平均最长等待从约 208.93 ms 降至 201.40 ms。种子 1 的最长等待从 201.9 降至 186.3 ms，种子 3 从 240.3 降至 165.6 ms。原来的微软回归用例已通过，它和逐场逐种子严格比较执行不同判定。

|相对冻结基线的下降项分组|涉及场数，可重叠|下降项数|
|---|---:|---:|
|冻结、停顿和最长等待|46|82|
|实际显示画质与模糊时长|75|171|
|首图、画面延迟和排队|59|83|
|帧数、跳帧与帧率变化|71|103|
|码率与降档|80|205|
|线上字节、重传和丢包|76|151|

另有独立的首图目标。前置版本 `cf5c6d35` 的 75 场开发轨迹中，34 场达到 3 秒内且 38 dB，41 场未达到。前置首图实验也记录了个别阶段的画面延迟上升。须在最终候选重新测量，不能用 144 场结果替代。软件回放不证明硬件编解码、建连耗时或实际屏幕呈现达标。

## 如何复验

在包含本页的提交上直接核对归档。下列比较依次应返回 0 和 1。修复前记录来自 [桌面包 15ba745](https://github.com/wmkrfjnwvb-svg/PeerDesk/tree/15ba74553171f49c7efed4b459144a4942d21dc3)，与 `dcc89f41` 的 ms144 轨迹、批运行器和产品执行代码一致。原始 CSV 仅作证据，请勿写回基线。

```sh
d=docs/roadmap/evidence/2026-12-13
python3 -I scripts/paired-compare.py "$d/pre-fix.csv" "$d/combined.csv" --strict
python3 -I scripts/paired-compare.py crates/e2e/bench/ms144/baseline.csv "$d/combined.csv" --strict
```

需要重新生成时，分别用 `git worktree add --detach` 检出 `dcc89f41` 和 `908b0e90`。两棵树各自从仓库根目录执行下面的命令，使用同样的工具链和独立构建目录。分开运行覆盖率和重负载仿真，避免实时音频与解码争用 CPU。旧版并发下出现过两项超时，隔离后通过，负载下的稳定性仍需单独验证。

```sh
export CARGO_TARGET_DIR="$PWD/target"
RUST_TEST_THREADS=1 CARGO_BUILD_JOBS=2 bash scripts/coverage.sh --locked --no-fail-fast
cargo test --locked --release -p peerdesk-core -p peerdesk-media --lib --no-fail-fast
cargo test --locked --release -j1 -p peerdesk-e2e --no-fail-fast \
  --test recorded_idle_restore --test recorded_refinement --test recorded_scene_change \
  --test startup_blur_gate --test static_refine_pixels --test ms_traces -- --test-threads=2
cargo build --locked --release -p peerdesk-e2e --example batch -j2
"$CARGO_TARGET_DIR/release/examples/batch" --jobs 3 --out "$CARGO_TARGET_DIR/ms144.csv" crates/e2e/bench/ms144/worlds
```

分别把两份新结果作为修复前和候选，重复上面的双比较。使用同一份候选数据，不拼接不同版本的成功行。完整 E2E 另跑 `cargo test --locked --release -p peerdesk-e2e --no-fail-fast`。全仓格式检查此前还报告两个未改动文件 `crates/client/src/remote.rs`、`crates/mobile/src/lib.rs`。

## 下一步与停止条件

1. 从[历史分叉记录](00-baseline-history.md)的 `ms-02683 / 4` 和 `ms-05729 / 11` 开始，逐包核对第一处到达报告、在途结算、发帧与显示分歧。保留真实乱序样本，分别证明统计差异和传输行为变化。检查任何重传改动时带上 `ms-05729 / 2`，避免重新引入过期参考帧抢发。
2. 在同一候选上补齐默认 E2E、两组严格比较、首图与持续体验、原有专项回放和跨平台验收。缺行、错误、任何一项下降均禁止合并。当前未触发打包或真机任务。
3. 历史门槛全部通过后，才用通过的主线单独复验 08。发现回退时保留对应的输入、提交和首个分歧，从已知版本开新工作树复现。当前主线没有产品代码需要回退。
