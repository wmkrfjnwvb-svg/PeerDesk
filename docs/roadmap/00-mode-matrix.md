# 00 将桌面发送档位带入 MMSys 回放

底本 `cf4e6eca2894bd6afa17f5e5faf8a4df1cc1f610`，实现 `61d9a0292781aa38873fceabebde0206c4c9c64f`。沿用[网络仿真和传输策略](00-network.md)的 Azure 轨迹、固定种子、按阶段比较和既有验收门槛。未修改产品码控、采集、帧率调节和回归基线。

## 两个时钟

旧世界的 `fps` 同时决定合成桌面动作步进和发送初始目标。`policy office`、每阶段帧数、世界文件名和 CSV 结构全部保留。旧 360 fps 列表示 360 次源刷新加旧办公策略，不能当成用户选择 360 fps 的结果。换源帧率还会改变合成桌面动作推进速度。

新世界显式写入 `policy desktop` 和以下三个键。生成器指定任一新选项即进入此格式，未指定的另外两轴取表中默认值。三个选项都省略才生成旧世界。未知、缺失或重复键报错。

| 世界键 | 生成器选项 | 可选值 | 默认 |
|---|---|---|---|
| target_fps | `--target-fps` | auto、30、60、144、240、360 | auto |
| quality | `--quality` | auto 自动、smooth 流畅、hd 高清、ultra 超清、original 原画 | auto |
| usage_mode | `--usage-mode` | everyday 日常、design 设计 | everyday |

- `--fps` 仍只决定合成源刷新、阶段帧数和仿真时长。原有时间步长为 `floor(1_000_000 / fps)` 微秒，360 次输入对应 999720 微秒。高频输入继续推进画面，每拍保留变化，发送端按产品 `frame_gate` 判断是否编码最新画面。
- 桌面 `crates/client/src/gui/app.rs` 默认给被控端 60 fps。`settings.rs` 的 `HostFrameRate::resolve` 和 `session.rs` 的会话快照选择策略。仿真按同一表将自动映射到 OFFICE、手选映射到 FIXED_TARGET，直接调用 `ContentPolicy::with_quality`、`with_mode` 和 `sending_fps`。自动 60 与手选 60 的回退档位不同。设计模式将发送目标限制到 30。未模拟独立分辨率选择。
- `CodecKind::make`、同步和延后编码的 `SenderConfig`、节奏器的帧间隔和会话记录取模式生效后的发送目标。世界的 `max_bps` 仍为调用方上限，手动画质的进一步限制由已有发送器和编码器执行。网络真值只供网络模拟使用。
- 该实验表示源每帧都可唤醒发送端的负载。产品 `crates/net/src/host.rs` 以 `tick_or_wake` 接收定时拍和采集唤醒，实际采集行为还受平台影响。底本 `FpsGovernor::due` 允许提前 10%，故 360 Hz 输入配 30 fps 目标时第 11 拍就可能放行。没有给仿真另加限速或截断显示统计。实测若超过目标应如实记录。此处没有证明特定平台能产生相同唤醒节奏。

## 最小复验

一条开发集轨迹、1 秒高频视频、固定 320×240 与种子 1。以下命令生成 60 个世界。缩小矩阵可只取 `--target-fps auto,144 --quality hd --usage-mode everyday,design`，得到四个世界。先构建一次带有本补丁的对照程序，再构建同样接入本补丁的候选程序，两者读取同一目录。

```sh
python3 -I scripts/mmsys_worlds.py --out modes --cases ms24-01214 \
  --workload motion --rtt-ms 50 --sizes 320x240 --fps 360 --seconds 1 \
  --target-fps auto,30,60,144,240,360 --quality auto,smooth,hd,ultra,original \
  --usage-mode everyday,design
cargo test --release --offline --locked -j1 -p peerdesk-e2e --lib desktop
cargo build --release --offline --locked -j1 -p peerdesk-e2e --example desktop_metrics
before/desktop_metrics modes/*.world > before.csv
after/desktop_metrics modes/*.world > after.csv
python3 -I scripts/compare_desktop_metrics.py before.csv after.csv --manifest modes/manifest.csv
```

`before/` 和 `after/` 分别存放构建后留存的独立二进制。导出器若失败，丢弃该次不完整输出。首图另按原规则使用静止场景和 `--startup` 比较。1 秒小场景用于接线检查，不能替代突变恢复、旧 144 场、长会话或设备验证。

## 可追溯性与配对

世界名、世界文本、会话键和清单均区分三项设置。文件内容哈希覆盖策略、网络和工作负载。新 CSV 保留全部旧指标，末尾附加三项设置和 `sender_fps`。该列报告模式生效后的配置目标，`requested_source_fps` 报告源刷新，`displayed_fps` 仍取实际显示帧数除以阶段仿真时长。

每个 CSV 只导出一种格式。比较器按世界哈希、种子和阶段配对并复核阶段负载、三项设置及发送目标。不同文件顺序可配对，同一哈希而标签不同、同为 30 目标但模式不同、旧与新、缺失阶段、缺少档位列或清单不符均拒绝。静止阶段未清晰导致 `sharp_ms=NA` 时，即使双方均 NA 也判证据不足。跨档位做横向观察时另列结果，不当作同策略前后收益。

## 工作记录

2026-12-12，先在旧代码复现两处问题，生成器不接受新轴，比较器忽略额外档位列。增加显式世界格式、独立发送目标和比较器校验后，生成器 10 项、比较器 13 项测试通过。独立 rustc 测试用本树的桌面解析和核心策略，5 项通过。按原命令重建 75 个启动、20 个办公、35 个运动世界，与底本生成物逐目录比对，130 个文件和 3 份清单逐字节相同。另实际生成上述 60 个新世界，源帧数与阶段数保持一致。

本次仅执行独立验证。现有共享依赖缺少桌面画质及帧率类型，不能用其验证整库。已添加世界读写、会话键、同步和延后编码时钟的集成测试，待用当前源码构建后执行。未以生成成功推断真实 H.264 结果或零退化。
