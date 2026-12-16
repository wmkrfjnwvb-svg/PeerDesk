# PeerDesk 开发交接

**主线 `v1-codex` · 2026-12-16 · P0.3 阶段测试版 [451261a8](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/451261a8db2f1a5ccb992c7c6c6000bac3e66220)**

先确认用户运行的版本、两端系统和实际编码后端。沿同一次会话找第一处行为差异，最后核对画面、输入响应、流量和计算时间。

## 当前版本与边界

**后续开发和新增回归以 `v1-codex` 为准。** 2026-12-16，`v1` 从 `63331270` 快进到 `3c473c83`。下一轮 H.264 使用[同配置 144 场开发基准](../crates/e2e/bench/ms144/README.md)逐项对比。原有 768 项是相对 `93aaefc` 冻结表的历史差距，另行跟踪。4G、5G 和 Starlink 等扩展数据单独统计。

- [测试包、校验值和 CI](roadmap/build-451261a.md)覆盖 Windows、macOS、Linux、Android 和三端服务端。没有发布、部署或 iOS 安装包。当前构建含上轮的账号客户端、P0.1 逐帧观测、P0.2 同源恢复及 P0.3 交付测量。本次在 `21e7050a` 上合入 `4c369a64`，包括 `9423b98` 的发送仲裁和 `5b67273` 的编码预算。合并树与来源树一致。上一个测试包是 `21e7050a`。
- [00–12 状态和手测](roadmap/integration.md)按功能列出未验项目。01 看门狗与恢复、08 仅观看已入主线。03–05 帧率、画质、分辨率已有[内核接口](../crates/core/src/policy/presentation.rs)，单独原型里的控件和协商尚未合入。硬编、旧端双向互通和 Wi-Fi 长测未在本轮完成。
- [分支总表](BRANCHES.md)只列 `main`、`dev`、`v1` 和 `v1-codex`。后续开发从最新 `origin/v1-codex` 开始。历史研究过程可用 `git show 4c369a64:docs/HANDOFF.md` 查阅。

## 客户端默认路径

- `00a667ac` 已启用 H.264 交付测量和批次置信度。客户端无需设置仿真参数。[协议约定](compat.md)要求两端同时支持 `H264` 和 `H264_SAME_SOURCE` 才启用同源帧头。旧端使用原帧头。同步软件编解码有有效像素证据时才能保护已显示区域。采集重开后重建证据，硬编、GPU 和手机原生直显无法核对像素时沿用原路径。
- [逐帧匹配](roadmap/00-frame-quality.md)和[同源恢复](roadmap/00-h264-temporal.md)在 `10a8838c` 合入。[交付测量与调度](roadmap/00-h264-trial-bound.md)在 `01732b78` 合入。定位第 309 帧先看[模块职责](roadmap/00-h264-ownership.md)和[发送仲裁](roadmap/00-h264-flight-admission.md)，定位第 214 帧先看下表。
- 上轮用能力位模拟旧端，仍需用旧版发行包双向连接，确认画面与操作。双新端检查弱网恢复后立刻滚动或切窗、缩放、采集重开、断开和撤权。账号登录依赖服务端配置，另验多设备、手机设置与触控边界。

## P0.3 结论与续接

**与同配置横带相比，144 场零退步。历史冻结与默认端到端仍有失败。** [本轮 CI](roadmap/build-451261a.md#验收与复验) 行覆盖率 99.04%，真实程序回环和 NAT 通过。默认仿真 159 项通过、4 项失败、10 项忽略，失败项与合并前相同。

下表复核软件 OpenH264 的归档结果，覆盖 12 条微软轨迹，每条 12 个种子。计数单位是每个场景的指标或停手阶段。不同对照各自计分。

|对照|当前结果|解读|
|---|---|---|
|[同配置横带](roadmap/evidence/2026-12-14/05719/feedback-chain/band/trial-144.csv)|52 进、0 退|12 场改善，132 场持平。ms-02683 种子 9 的第 214 帧重传 16 → 0，提前约 253 ms 实显|
|[修复前 `e9e2049`](roadmap/evidence/2026-12-15/05729/cost/bridge/round144/results.csv)|39 进、28 退|原十场恢复到横带，同步撤回其中 28 项改善。其余 134 场除运行耗时外逐列一致|
|[早期主线回放](../crates/e2e/bench/mmsys-startup/observations/replay-4fc78650/ms144.csv)|121 进、0 退|累计 36 场获益。相对冻结表的差距从 798 项降至 768 项|
|[历史冻结表](../crates/e2e/bench/ms144/baseline.csv)|108 场仍退 768 项|横带原有 774 项中消除 6 项，另 17 项缩小差距，无新增。停手后严格小于 500 ms 恢复的阶段有 500/1584，历史已过、当前未过的有 12 段|

先读[第 214 帧、原十场和失败方案](roadmap/00-h264-service-budget.md#2026-12-16--十场回归修复与同版全量)与[逐项差距](roadmap/evidence/2026-12-15/05729/cost/paired/comparison.csv)。在仓库根目录刷新远端跟踪引用后，只读复核现有结果，无需重新仿真。

~~~bash
git status -sb
git fetch --no-tags origin refs/heads/v1-codex:refs/remotes/origin/v1-codex
git log -1 --oneline origin/v1-codex
d=docs/roadmap/evidence/2026-12-15/05729
python3 -B "$d/cost/paired/check.py"
python3 -B "$d/gate.py" "$d/cost/paired/results.csv"
python3 -B "$d/cost/progress.py" "$d/cost/paired/results.csv"
python3 -B scripts/network_contract.py
~~~

**停在这里，待讨论下一步。** [P0.3 后续问题](roadmap/00-network-next.md#p03续接)集中在测量何时完成、控制器何时采纳、发送端能否同时增加在途量。先读 ms-02683 种子 4 的旧记录，核对首个不同的开编决定。用 ms-05729 种子 11 区分队列溢出和随机丢包。已知单批限窗方案能降低冻结但会损失两项码率，不能直接恢复。改动后先单场改善且其他项无退步，再扩大同线、原十场和 144 场，历史与默认测试分别报告。

## 日常定位与十倍慢放

1. 先查历史。按提交、二进制、功能开关、世界哈希、种子和指纹定位。按[开发基准命令](../crates/e2e/bench/ms144/README.md)保留同配置日志。`scripts/bench-ms144.sh` 另测默认配置。直接调用 `batch` 时带 `--archive 新目录`，同一轮保留指标、逐帧、逐包、反馈和压缩网络日志。每场有 `result.csv` 才算完整。旧的单行汇总表无法还原未记录的包。
2. 从一个异常事件追溯到第一个决策差异。用 `trace_id` 区分世界，`step` 确定同一微秒内的顺序，`call_id` 和 `parent_id` 还原调用。用 `at_us` 对齐逻辑时钟，`elapsed_ns` 只看执行成本。分别检查真实显示帧、触发包、补发序号和反馈序号。
3. 有轨迹直接读。只在需补函数证据时，给目标世界做[独立插桩和十倍慢放](roadmap/00-h264-function-trace.md)。`--slow` 延长实际运行时间，不改仿真时刻、丢包、重传期限和带宽。普通归档含显式决策，函数级记录范围以插桩产出的 `functions.csv` 为准。不可用插桩副本打包。
4. 先列明目标指标。改动后只跑新版本同一世界，用 `scripts/check-h264-world.py` 与历史对照。目标未改善、其他指标退步或关键证据缺失，就留在这条分析。单条通过后才扩大验证。保留原验收门槛，不以均值抵消退步。以下历史命令示例取自 ms-05729 种子 4，独立请求时钟诊断版第 309 帧第三次补发在理想排队条件下仍晚 1,867 µs。

~~~bash
# 已有记录，以下命令只读。one 指向 target-history/<批次>/traces/<世界哈希>
python3 -I scripts/network-trace.py "$one" --frame 309 --chain --calls
python3 -I scripts/network-trace.py "$one" --media 1479
python3 -I scripts/network-trace.py "$one" --feedback 710
python3 -I scripts/check-h264-world.py "$history" "$one/result.csv" max_wait_ms

# 只在确实需要补录时执行。此处保留的是仿真开关，客户端不需要它们。
run=$(mktemp -d)
world=crates/e2e/bench/ms144/worlds/1e6802d059e9f2e4.world
bash scripts/build-network-trace.sh "$run/bin" --features h264-link-service,h264-batch-confidence,h264-stationary-band
"$run/bin/trace" --slow --temporal "$world" "$run/slow"
python3 -I scripts/network-trace.py "$run/slow" --frame 309 --chain --calls
# 仅当旧记录也是同一版本、输入和插桩范围，才逐函数核对快慢两份结果
python3 -I scripts/network-trace.py "$normal" --compare "$run/slow" --calls
~~~

## 从这里接手

先读本机适用的 `AGENTS.md`（如有）、[工程约定](../CLAUDE.md) 和本文。负责人最新明确的要求优先。旧文档里的开发分支、人员分工、排期和发布指令只作历史参考。首次接手无需读完所有研究记录。

|要回答的问题|查哪里|
|---|---|
|下一轮先做什么？|[网络算法与仿真优先级](roadmap/00-network-next.md)。本轮测试入口见上方版本说明与十倍慢放，未通过项继续用原门槛验收。|
|某功能是否已合入，手里的包能验证吗？|[集成记录](roadmap/integration.md) 查功能提交、测试包对应源码、通过范围和手测步骤。用 `git merge-base --is-ancestor` 核对提交关系，摘取过的补丁另查实际差异|
|为什么这么设计，哪些方案试过？|[00–12 专题](roadmap/README.md) 查现状和反例，[研究索引](research/README.md) 查原始依据。文档进入主线不代表实现已合入|
|怎样重放网络问题？|[微软仿真选样与七项覆盖缺口](roadmap/00-network.md#微软仿真覆盖报告)、[微软数据和生成器](../crates/e2e/traces/mmsys24/README.md)、[H.264 实测与比较](../crates/e2e/bench/mmsys-startup/README.md)、[历史 144 场](../crates/e2e/bench/ms144/README.md)|
|下一次接手怎样检查新数据？|[00 数据交接](roadmap/00-network.md#新数据交接)区分[微软可选启动 400 场](../crates/e2e/traces/mmsys24/README.md#可选启动集-start400)和[7 组外部实测](../crates/e2e/traces/measurements/README.md)。[4fc78650 回放记录](../crates/e2e/bench/mmsys-startup/observations/replay-4fc78650/README.md)包含完整开发集、默认套件、冻结对照和外部合成压力测试。先复查 q-0635 清晰后回落，未修改算法。|

**合并顺序**　以 [00–12 当前状态与收尾清单](roadmap/integration.md) 为准。与网络算法无关的功能可单独验收、逐项合并。核对实际差异和既有失败，先处理任何新增退化。仅涉及握手授权的改动仍须验证新旧端、输入和工具权限。影响估计、码控、帧调度、补发或自适应的部分单独验收，两套基准每项都须持平或提升。

## 沿一条会话读代码

下表路径相对仓库根目录。先分清**一次访问、一次连接、一帧画面**。断网重连和中继切直连都可能在一次访问里创建新连接。记录访问开始时间，每次换连接另记时间和代次，避免旧帧、旧反馈或旧权限串进新会话。

|现象|先读的入口|第一步怎么查|
|---|---|---|
|连接慢、切路、重连|[访问生命周期](../crates/net/src/viewer.rs) → [控制端](../crates/net/src/controller.rs) 与 [被控端](../crates/net/src/host.rs)|分开解析、会合、鉴权、选路和首个媒体包。优先直连，保留失败回退与用户主动选中继的路径|
|首图模糊、静止不恢复|[收发状态机](../crates/core/src/media.rs)、[按帧估计](../crates/core/src/framecc.rs)、[缩放](../crates/core/src/scale.rs)、[节奏控制](../crates/core/src/pacer.rs)|沿同一帧查采集尺寸、编码预算、实际字节、发送跨度、确认、参考帧、解码像素和最终缩放。发送慢时，接收跟得上只能证明带宽下界|
|点击迟钝、卡顿、白屏|[输入与画面关联](../crates/core/src/reaction.rs)、[平台采集](../crates/platform/src/capture.rs)、[编解码](../crates/media/src/)、[桌面显示](../crates/client/src/gui/viewer.rs)|用输入序号追到包含反馈的画面。区分静止无变化、采集失败、队列阻塞、缺参考帧和已解码未呈现|
|复制后粘贴灰色、文件没到|[系统剪贴板](../crates/platform/src/clipboard.rs) → [同步](../crates/net/src/clipsync.rs) → [文件传输](../crates/net/src/files.rs)|分别查系统提供的格式、变更序号、协商与权限、对端读取请求、实际传输和写入。先测同机复制粘贴，再测双向跨机、重复复制与取消|
|界面状态错误或偏好串设备|[桌面](../crates/client/src/gui/)、[移动端桥接](../crates/mobile/src/)、[Android](../android/)、[iOS](../ios/)|区分用户选择、协商结果和实测效果。帧率、画质、分辨率的[目标设计](roadmap/03-desktop-per-peer.md)是从浮动助手按已认证的远端设备设置，不能按名称或地址串用|

[核心库](../crates/core/src/lib.rs)由调用者传入时间、随机性和事件。策略尽量写成可重放的状态转换，真机与仿真调用同一份决策代码。[网络层](../crates/net/src/lib.rs)执行 QUIC 收发和计时，视频和输入用数据报，控制消息和文件用可靠流。平台层负责系统权限与设备接口。修改前写清谁拥有状态、谁能更新、何时失效。

例如，采集线程只保留最新一帧。想知道丢帧发生在哪，把同一时间窗内的画面变化次数、编码器取帧数、发送帧数、成功解码数和实际呈现数排在一起。变化多但取帧少，先查调度与编码耗时。发送多而解码少，再查分片、重传和参考帧。

[自建服务](../crates/server/)与[管理台](../web/)应能独立部署。托管官网、账户、支付及运营数据留在私有项目，自建端不能强依赖托管账户或数据库。接口调整先看[服务边界](roadmap/service-boundary.md)和[兼容矩阵](compat.md)。

## 从反馈到永久回归

1. **找准事件。** 记录版本或提交、控制方向、系统、直连或中继、实际编解码后端。两端时区可能不同，用脱敏的连接事件、帧号和切路顺序对齐。各端用本机单调时钟计时，不直接相减两台机器的时钟。把观察、推断、待证问题分开。
2. **先让旧版失败。** 冻结源码、输入、随机种子、预期和首份结果。抽出最小触发顺序，再把它放回完整链路。偶发问题优先控制事件次序，例如[剪贴板写入返回前再次复制](roadmap/clipboard-replay.md)。用同步点复现竞态，避免靠反复重跑或加长等待碰运气。
3. **一次验证一个原因。** 先量采集、排队、编码、发送、在途、重组、解码和呈现。若低码率发生在编码队列已堵塞之后，先对照编码耗时，再判断网络。两次修复基于同一假设且都失败，写下假设，检查哪个模块重复扣了预算、哪个模块持有过期状态。
4. **把反例留在仓库。** 纯逻辑做单测，时序、网络和计算开销做确定性仿真，跨端行为做 E2E。包含失败、恢复和相邻边界。修复前确认因预期原因失败，修复后重跑同一输入，再跑原有回归。系统特有行为补对应平台验证。
5. **允许重做算法。** 先看已否决的方案，再针对瓶颈查标准、RFC、WebRTC 等公开资料。可改探测、反馈、编码调度和传输策略。把测量、决策、执行分开，每个阈值写清单位、证据和适用边界。比较时保留旧实现或能复跑的旧提交。

## 怎么判通过

**清晰度与延迟优先，帧率、码率、流量和资源分别验收。** 本轮用 H.264，软编解码与硬编解码都要测。记录实际启用的后端、分辨率、实显帧率和线上字节，不能用请求档位、编码 QP 或帧尺寸代替结果。

|检查|不变的判定|
|---|---|
|[整机第一眼](roadmap/first-picture.md)|从用户发起连接到实际呈现首幅有效桌面，争取 1 秒内，最长 3 秒，首幅同源亮度 PSNR ≥ 36 dB。准备时只显示连接进度。先糊后清、旧画面、无图均失败。切路不重置计时|
|[既有媒体首图测试](../crates/e2e/tests/startup_blur_gate.rs)|从媒体会话开始，首图 ≤ 1,000 ms 且达到 38 dB 清晰线，首图即首次清晰，原模糊期严格 < 500 ms。整机预算不能放宽这条断言。媒体仿真通过仍需补齐握手和显示实测|
|持续体验|停下操作后 0.5 秒内恢复清晰，保留原冻结上限 1 秒以及更严的场景断言。核对运动画质低分位、静态文字和彩边、输入到画面延迟、卡顿和流量。静止无变化与该出图却没出图要分开|
|零退化|以改动前 `v1-codex` 的同配置回放判断新增退步，历史冻结检查单列。固定内容、世界哈希、种子、编解码器、耗时模型和时间窗。逐场景、逐种子、逐阶段、逐指标按原方向比较，只接受持平或改善。任一退步即未通过，平均值和统计显著性不能抵销|
|证据完整|无图、缺测、无效测量、时间轴错位分别记录，不补零、不删样本、不换计时起点。重跑保留首份失败，真机噪声另列。不得以重录基准、修改预期、扩大排除项或放宽时限通过检查|

### 新工作区的第一轮检查

在仓库根目录运行。先看当前改动和磁盘余量，核实远端主线。下面两组测试和输入生成只需 Python 3.10+ 标准库，无需下载原始 ZIP。每次生成到新目录。

```sh
git status -sb
git fetch origin v1-codex
git log -1 --oneline HEAD
git log -1 --oneline FETCH_HEAD
df -h .
python3 -I scripts/test_mmsys_suite.py
python3 -I scripts/test_mmsys_observations.py
run_dir=$(mktemp -d) && python3 -I scripts/mmsys_suite.py "$run_dir/inputs"
```

预期生成 75 场启动、20 场办公、35 场运动。这里验证输入和归档结果能否复核。当前归档的严格比较因缺测返回 `2`，测试能识别这个失败也会显示 `OK`。改传输时按[实测步骤](../crates/e2e/traces/mmsys24/README.md)给生成器传入 `--metrics`，对修改前后分别运行真实 H.264。开发集与留出集分开，仿真提供的容量和丢包真值只供评估，禁止送入产品估计器。

按[固定工具链](../rust-toolchain.toml)准备 Rust，覆盖率另需 `cargo-llvm-cov`。每个 worktree 用独立构建目录，一次只做一个大构建。验收前冻结提交，确认 `HEAD` 正确，不在仍有人编辑的目录构建。先筛查升档问题，再做全仓覆盖率与默认 E2E。完整的[回放、平台和手测要求](roadmap/integration.md)另行执行。

```sh
export CARGO_INCREMENTAL=0
export CARGO_TARGET_DIR="$PWD/target"
cargo test --locked -p peerdesk-core --lib -- media::tests::ownership_ media::tests::packet_ scale::tests
RUST_TEST_THREADS=1 bash scripts/coverage.sh --locked --no-fail-fast
cargo test --release --locked -p peerdesk-e2e --no-fail-fast -- --test-threads=2
```

改动传输、帧率控制或编码时，先按[同配置复验](../crates/e2e/bench/ms144/README.md)核对开发基准。以下另查默认配置的历史冻结结果和 Wi-Fi 长测。

```sh
bash scripts/bench-ms144.sh
cargo test --release --locked -p peerdesk-e2e --test e2e light_activity_on_wifi_keeps_the_rate -- --ignored
```

[覆盖率脚本](../scripts/coverage.sh)要求行覆盖率 ≥ 99%，沿用原排除范围。单列未运行、忽略和失败。E2E 指纹变化由主审逐条核实原因，确认原指标未退步后再处理。脚本测试、局部单测与完整产品验收分开报告。

## 写代码与做审查

- **遵守 [ub-mode](https://github.com/unclebob/ub-mode)。** 开发、测试、审查前读本地 `.agents/skills/ub-mode/SKILL.md`，找不到就查已安装位置或上游原文。先写会因正确原因失败的测试，用最小修改跑通，再整理命名和结构。无法执行的检查写明原因。
- **一个决定只放一处。** 在边界解析与校验数据，用类型区分无样本、零值、过期和拒绝。共享状态明确唯一写入者。重试、取消、断开和重连要能安全重复。不要用兜底默认值吞掉错误或放宽权限。
- **遵守 Rust 工程约束。** 生产代码禁用 `unwrap`、`expect`、`panic!`、越界索引、通配匹配和截断转换。`unsafe` 限平台层与媒体层的系统接口，逐处解释 `// SAFETY:` 不变量。中文注释写约束和理由。按仓库配置检查格式和 lint，不压制告警过关。
- **界面改动看真实操作。** 读 [UI UX Pro Max](https://github.com/nextlevelbuilder/ui-ux-pro-max-skill) 与[设计规范](design/peerdesk/MASTER.md)。沿用组件与主题，核对中英文、浅深色、窄窗、高缩放、键盘焦点、触屏、空态、加载、失败与撤销。保存脱敏截图，跑点击到生效的 E2E。
- **老端保持可用。** `1.x.y` 中 y 为小版本，同一 x 内必须双向互通。x 为大版本，默认仍兼容。只在末尾追加兼容字段，新消息先协商能力，按双方交集启用。先支持读再切换写，测新旧控制端、被控端和服务端，不能随版本发布自动提高 `MIN_VERSION`。

## 长期协作约定

|角色|任务与交回内容|
|---|---|
|主会话与主力（high）|拆分、设计、功能实现、复杂修复、根因判断与独立审查。主会话核对实际差异和原始证据，负责验收与合并。小问题或关键路径可以直接处理|
|轻量（low）|命令、测试、日志筛选、资料整理和明确的辅助检查。只交回命令、版本、通过与失败数、基线差值、少量必要证据和疑点。长任务用后台命令，避免持续轮询|

只使用负责人指定的两档模型。具体映射按仓库外最新项目约定，派发时显式指定型号和推理强度，不自行替换或升级。公开文件和提交信息不写型号。默认逐项完成。委派开发、测试或审查时，明确读写范围、基准提交、工程约定、ub-mode 原文位置、禁止事项和通过条件。只提供必要上下文。独立审查只给问题、代码和证据，让审查者自行判断根因。

常规可逆工作自主推进。确需新增授权、费用或产品决策，或多次有证据的尝试仍无法推进时，说明事实、假设、复现方法、尝试结果和待决定事项。继续不依赖该决定的工作。要求暂停下一阶段时不新开任务，已运行的有效测试保留结果。明确要求停止时记录中断点。

## 提交、发布与下次交接

1. 从最新 `origin/v1-codex` 切独立分支，保护已有改动。合并前检查共同祖先、净差异和已摘取的补丁。一次只验一项，未达标的实验保存到来源分支。每个独立成果及时提交并推送，核对远端 SHA。保留分支，负责人明确指定清理时先归档并核对可恢复性。不强推。仅在负责人明确安排时将 `v1-codex` 同步到 `v1`，不向 `dev` 合并。
2. 先跑本地回归，再按实际缺口安排定向 CI。先看[工作流](../.github/workflows/ci.yml)和同分支在跑的任务，避免覆盖。Linux CLI 认 `peerdesk-linux-cli`，低配 Linux 认 `nuremberg`。Windows 硬编实机与外部反馈设备分别记录。无对应环境就标缺测，不扩大到无关节点。自托管机器只跑受信任的提交。纯文档提交带 `[skip ci]`。未获安排不打包、发布或部署。
3. 公开仓库禁止提交原始用户日志、凭据、真实标识与私有数据。不要在聊天中索取密钥，不复用暴露过的令牌。按[脱敏实现](../crates/client/src/redact.rs)核查地址、设备码、指纹、SSID、MAC、邮箱与本地路径。诊断数据不用于训练。测试使用隔离环境，不注入开发机真实键鼠，不重启或关机，不绕过锁屏、系统授权或用户撤权。1.0 发布前核查[预览日志开关](../crates/net/src/logfile.rs)已关闭。
4. 遵守 Apache-2.0 与[第三方声明](../THIRD_PARTY_NOTICES.md)。不读取或引入 GPL、AGPL、LGPL 实现，不读专利原文，不自动接受协议。引入外部内容先核实授权，保留来源和修改说明。微软摘录按 CC BY 4.0 署名。
5. 把研究、设计、失败对照和复验命令写入对应专题。主线维护分支表和验收记录，本文只更新长期规则、入口与近期结论。中文简报说明结果、遗留风险和下一步。交班前确认另一人在干净目录能找到同一输入和提交。

**每项交接至少留下这五行**

```text
功能编号、用户现象与目标
来源提交、主线合入状态与可测试版本
可复现输入、环境、命令、首个失败与已确认原因
修改前后逐项结果、覆盖率、兼容性、尚未验证的范围
下一步最小实验、判定条件与回退点
```

早期文档引用的 [§4.4 蜂窝直连](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/a66556521a9ea573f131fd95125542753b1fa12a/docs/HANDOFF.md#L113) 和 [§4.4e 锁屏采集](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/a66556521a9ea573f131fd95125542753b1fa12a/docs/HANDOFF.md#L169) 保留在旧版交接中。历史观察需要在目标版本复核。
