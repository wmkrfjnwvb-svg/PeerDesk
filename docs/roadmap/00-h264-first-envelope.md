# 00 · 首图合格字节与物理时间窗

## 先检查共同前提

[积压复查](00-h264-first-drain.md)和[限量试发](00-h264-first-grant.md)都沿用了同一前提，**当前已发布首图的所有字节，能靠改变出队节奏赶在 3 秒内交付**。两次在 700 kbps 恢复至 1 Mbps 时都失败。四个参与者中，编码器决定独立 IDR 的长度和发布时刻，节奏器决定交网顺序，链路负责实际串行化，接收端必须完成重组和解码。即使后三者不额外等待，第一项仍超过可传容量。先移除“已编码长度固定”的前提，离线检查相同表示尺寸下能否兼顾质量与长度。

## 先给结论

独立实验 `codex/h264-first-envelope`，起点 `3eb2bf4`。保留 38 dB，原分辨率 Main/CABAC 可以减小这张首图，**0.7 → 1 Mbps 依然慢 117.582 ms**。所有比较都只改 H.264 软件编码语法。产品默认、网络决策、QP、原断言均未改。没有证据支持凭首图特征硬设首批字节上限。

## 首图能用多少时间

1440×900，种子 1，首个 33.333 ms 后切窗。旧桌面在 112.650 ms 被取代，133.332 ms 重采，QP25 本地回解 37.802 dB，重编到 QP24 得 38.604 dB。291.732 ms 交网。两版都保留这两次编码和核验。

按 [sim.rs](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/a0df4861424e24bcf10b8d11751ba20626cfdab9/crates/core/src/sim.rs) 的单向延迟下限 90 ms、[解码时钟](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/a0df4861424e24bcf10b8d11751ba20626cfdab9/crates/e2e/src/decode_clock.rs) 下限 50.013 ms，3 秒期限前要在 2859.987 ms 完成串行化。恢复设置在 1000 ms，实际帧边界 1033.323 ms。先按连续服务且瞬时换速计算，预算为 `floor((1033323−291732)×0.0875 + (2859987−1033323)×0.125) = 293222 B`。每个原片最多 1162 B，另计 32 B 包头，无 FEC、丢包和补发。

[离线遍历](evidence/2026-12-13/h264-first-envelope/budget.csv)只在 QP22 至 30 的实测集合中取合格且原片总字节最小的一行。最晚发布由期限逆算，再减 133.332 ms 得到重采后任务可用时间，负数表示重采时已经来不及。理想显示列固定实际发布时间。

|档次|目标 dB|QP|实测 dB|含头 B|理想显示 ms|最晚发布 ms|任务可用 ms|
|---|---:|---:|---:|---:|---:|---:|---:|
|Baseline|36|27|36.408|265941|2781.751|603.517|470.185|
|Baseline|38|24|38.604|308152|3119.439|121.105|−12.227|
|Main|36|27|36.408|240202|2575.839|897.677|764.345|
|Main|38|24|38.604|278278|2880.447|462.523|329.191|

初次检查原 38 dB 合格表示得到 `308152 > 293222`。Main 新增约 14.9 KB 理想余量。种子 1、7、29，切窗、静止、打字、滚动、拖动、视频六种桌面在相同计时假设下，36 dB 两版均 18/18，38 dB 为 15/18 和 18/18，超限均为切窗。36 dB 仅为独立测量线。跨内容固定时间窗只比较长度，真实发布时刻另测。

## 真实链路还差哪里

[服务分解](evidence/2026-12-13/h264-first-envelope/service.csv)按交网时的速率逐包重建，`完成 = max(交网, 前包完成) + floor(字节 × 8000000 / 速率)`。每个原片用真实到达时刻复核，单向余量均为 90 至 93 ms。恢复前交网 65 包，最后一个按旧速执行至 1178.657 ms。两版首个空等均为序号 103 前的 1541.633 至 1544.457 ms。首次试发提速前已累计空等 115.293 ms。

|档次|理想显示|旧速积压及取整|空闲|末包抖动|超过解码下限|实际显示|
|---|---:|---:|---:|---:|---:|---:|
|Baseline|3119.439|43.567|199.723|0.947|14.494|3378.170|
|Main|2880.447|43.567|188.314|2.632|2.622|3117.582|

各项单位 ms。两版这张图均无丢包和补发。空闲是事后重建的链路状态，发送方当时只能看已返回的接收报告。不能用这张表事后提前解锁。即使移除 Main 首次提速前的全部空闲，本轮还差 2.289 ms。

## 哪些能力已证实

`22f51fc` 仅改软件后端，`6bf9310` 在 [E2E](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/a0df4861424e24bcf10b8d11751ba20626cfdab9/crates/e2e/src/lib.rs) 的 `new_software_encoder` 显式注入。先用旧构造跑红，SPS 读到 66，期望 77。改后软件测试带开关 6/6、关闭 5/5。首个 QP26 或非默认 QP 以及强制修复 IDR，都从 SPS/PPS 读回预期档次和熵编码位。

```mermaid
flowchart TD
  A["创建软件 H.264 编码实例"] --> B{"E2E 显式启用 h264-main-lab？"}
  B -- 否 --> C["原 OpenH264Backend::new · Baseline/CAVLC"]
  B -- 是 --> D["main_for_lab · 初始化用黑帧不发出"]
  D --> E["set_layer_qp · 各层 PRO_MAIN · iEntropyCodingModeFlag=1"]
  E --> F["强制首个对外 IDR · 后继维持同一档次"]
  C --> G["沿用首图本地核验和重编"]
  F --> G
  G --> H["交网 · 按真实反馈发送"]
  H --> I["软件接收端重组、回解、显示"]
```

[soft.rs](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/a0df4861424e24bcf10b8d11751ba20626cfdab9/crates/media/src/soft.rs) 在 OpenH264 初始化之后用 `ENCODER_OPTION_SVC_ENCODE_PARAM_EXT` 读改写。默认 QP26 的 Main 首帧也要先做初始化，避免发出 Baseline 再在 P 帧切档。[协议](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/a0df4861424e24bcf10b8d11751ba20626cfdab9/crates/core/src/proto.rs) 只有 `Caps::H264`，[会话](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/a0df4861424e24bcf10b8d11751ba20626cfdab9/crates/net/src/host.rs) 没有确认对端是否支持 Main/CABAC。故只允许已知软件双端的显式实验。未验证旧端、硬件、平台差异、跨分辨率参考链。产品启用前需要双方确认能力和可回退的全新 IDR 边界。

[逐像素测试](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/a0df4861424e24bcf10b8d11751ba20626cfdab9/crates/e2e/tests/h264_entropy.rs) 固定输入和 QP，先走一次空闲，再做四次同动作并固定画面，逐档强制 IDR、独立回解。另一组连续八帧用 `25 24 23 22 25 27 30 34`，同一解码实例保持参考。162 对独立关键帧和 144 对连续帧回解 RGB 像素差异均为零。126 对 P 帧中，36 对变大，最多多 42 B。连续帧结果只适用于这组固定请求。实际闭环可能因长度、时钟改变而改选后继 QP。

[编码记录](evidence/2026-12-13/h264-first-envelope/entropy.csv)中，独立 IDR 编码墙钟中位数从 20.555 增至 31.755 ms，回解从 18.312 增至 39.432 ms。初始化另列。早期[复杂度对照](evidence/2026-12-13/h264-first-envelope/smoke.csv)直接调用相同软件库并用实际桌面预热，首个 QP24 比正式黑帧初始化的测量多 4 B。Low、Medium、High 在三档 QP 下均未节省字节。该项只作前期排查。

## 启用实验后的闭环结果

- [十二场](evidence/2026-12-13/h264-first-envelope/paths.csv)按会话起点计首显。10 场更快，500 kbps 在 4 秒窗口两版均无图，10% 丢包慢 25.785 ms。20 Mbps 早切窗首显快 32.606 ms，后续细化从 2 帧显示到 13 帧，末帧 QP12，整场从 329516 增至 725400 B。
- [交替复测](evidence/2026-12-13/h264-first-envelope/recheck.csv)中，10% 丢包时组帧晚 22.212 ms，6/6 轮显示变慢。包数变化会改变随机丢失的对应关系。20 ms 聚合时 6/6 轮从超时变为达标，最慢 2997.397 ms，余量很小。
- [CPU 时间](evidence/2026-12-13/h264-first-envelope/cpu.csv)在单核上预热后各六次交替启动，统计子进程用户加系统时间，含建场、编码、验证和日志。9 个源帧到发布后首包到达前，中位数 413.298 → 528.199 ms。120 帧含回解和细化，480.916 → 686.012 ms。仿真编码仍用同一耗时模型，解码取 50.013 ms 和本次真实耗时的最大值。显示事件可能因负载变化。不能把仿真提前量直接算成设备端收益。
- [静态七例一对照](00-frame-quality.md)的帧表为 `low-frames.csv` 和 `main-frames.csv`，汇总为 `low-eight.csv` 和 `main-eight.csv`。两版均 8/8，首图均在 3 秒内超过 38 dB，后续无回落，总显示 17 → 18 帧。Main 原启动门槛 3/3，首图成本默认 7/7。
- **单独切窗仍 0/3**。按源变化重新起算，20 Mbps 晚切窗首显 415.438 ms 只有 27.777 dB，38 dB 需 1566.926 ms，原限 525.159 ms。早切窗 20 Mbps 和 700 kbps 首显分别 1182.343 和 3580.740 ms，原限 719.674 和 687.994 ms。停手 500 ms 也未守住。静态首图达标不能代替交互验收。

## 重放

代码 `822f936`，从本分支仓库根目录在单核 Linux 执行，选择可用 CPU 绑定外层 shell。默认版本与显式开关分别构建，公用相同 world。世界文件未携带编译特性，记录结果时要区分二进制。`trace` 的 `encode.log` 看 `first_db`、`retry_qp`、`verified_db`，`debug.csv` 查 `superseded`、`publish`、`receive` 和 `display`。码流档次由软件测试解析。

```bash
set -eu
export CARGO_BUILD_JOBS=1
a=docs/roadmap/evidence/2026-12-13/h264-first-envelope
p=$(mktemp -d)
bin="${CARGO_TARGET_DIR:-target}/release/examples"
for m in low main; do
  opts=()
  if [ "$m" = main ]; then opts=(--features h264-main-lab); fi
  cargo build --locked --release -p peerdesk-e2e "${opts[@]}" --example trace --example desktop_metrics
  cp "$bin/trace" "$p/trace-$m"
  cp "$bin/desktop_metrics" "$p/desktop-$m"
done
cargo test --locked --release -p peerdesk-media --features h264-main-lab --lib soft::tests -- --test-threads 1
cargo test --locked --release -p peerdesk-e2e --features h264-main-lab --test h264_entropy \
  -- --ignored --nocapture --test-threads 1 > "$p/entropy.log"
sed -n -e 's/^.*task,seed,action,/task,seed,action,/p' -e '/^sweep,/p' -e '/^chain,/p' "$p/entropy.log" > "$p/entropy.csv"
python3 -I "$a/replay.py" "$p"
python3 -I "$a/summarize.py" "$p"
python3 -I "$a/measure.py" "$p" "$p/modest.world" > "$p/cpu.csv"
python3 -I "$a/recheck.py" "$p" > "$p/recheck.csv"
src=crates/e2e/bench/mmsys-startup/observations/replay-4fc78650
python3 -I scripts/mmsys_worlds.py --catalog crates/e2e/traces/mmsys24/dev \
  --cases ms24-09002 --out "$p/control" --workload startup --rtt-ms 180 \
  --sizes 1440x900 --seconds 10 --fps 30 --encode-us 150000
for m in low main; do
  "$p/desktop-$m" --frames "$p/$m-frames.csv" "$src"/*.world "$src"/drops/*.world "$p"/control/*.world > "$p/$m-eight.csv"
  python3 -I scripts/frame_quality.py "$p/$m-frames.csv" "$p/$m-quality"
done
cargo test --locked --release -p peerdesk-e2e --features h264-main-lab --test startup_blur_gate --test startup_idr_cost -- --test-threads 1
# 以下原断言预计失败，保留退出状态。
cargo test --locked --release -p peerdesk-e2e --features h264-main-lab --test startup_idr_cost first_idr_must -- --ignored --nocapture
```
