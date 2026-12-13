# 利用同一张桌面的前后两次实显还能补清多少

**仅靠沿最近一次亮度变化方向修正，无法追回七场里丢失的 38 dB 静止段。** 这是离线可行性试验。它允许计算时看到真实采集源，得到理论最有利的连续亮度值。正常接收端拿不到这个答案。没有改动显示、评分、反馈、编码器或线上协议。

[14ed07b 的记录器](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/14ed07b/crates/e2e/src/residual.rs)只在软件 H.264 实显后观察，原评分先行。两张图必须来自同一份采集对象，帧号连续，两次解码和采集尺寸都相同。逐像素相同但已换代、跳帧或缩放均不得配对。保留上一幅图的引用用于比较，输出文件只有标量。

```mermaid
flowchart LR
    A["按实显帧号找到真实采集源"] --> B["先按原路径评分"]
    B --> C{"同一代、相邻实显、均为原尺寸"}
    C -- 否 --> D["只更新上一幅图"]
    C -- 是 --> E["误差、相邻亮度差和内积"]
    E --> F["整帧、16×16 或 4×4 各自求连续最小二乘"]
    F --> G["仅用于离线核对可达上界"]
    B --> H["原评分照常进入仿真结果"]
```

令采集、旧实显、当前实显的亮度分别为 S、A、B。每块内用同一个系数，尝试输出 B + k(B − A)。令误差 e = S − B，方向 d = B − A。能消除的平方误差上限是 ⟨e,d⟩² / ⟨d,d⟩。无变化时取零。每块独立取最优值，边缘不补像素。未模拟通道裁剪、整数舍入、估参开销和发送系数的代价。仅限这一种数学形式，不是其他滤波方式的上界。

## 连续投影的上限

[逐帧表](evidence/2026-12-13/residual/limits.csv.gz)共 656 对，649 对有亮度变化。中位值包含零变化。跨线只统计原先未达标、最优解达到的帧，既有达标帧不计入。

|分组|配对|整帧中位增益 dB|16×16 中位增益 dB|4×4 中位增益 dB|4×4 新过 36 / 38 dB|
|---|---:|---:|---:|---:|---:|
|7 场历史弱网|438|0.00255|0.01417|0.05232|1 / 0|
|静态八场|218|0.00557|0.03404|0.10050|1 / 1|

- 整帧统一修正没有一帧跨过任一条线。16×16 有两个 36 dB 临界样本，未跨过 38 dB。4×4 才多出一帧 38 dB。七场中的 36 dB 样本为 5d2fa60ceb5ae77d 第 161 帧，35.9054 → 36.0902 dB。
- 08303 第 24 帧在 4,808,949 µs 从 37.8608 理论可到 38.0013 dB，原本 4,952,345 µs 首次达标，最多提前 143,396 µs。00309 第 28 帧在 6,003,813 µs 从 35.9118 理论可到 36.1939 dB，原本 6,143,936 µs 首次达到 36 dB，最多提前 140,123 µs。均无法改变 3 秒结果。
- 每一帧的未修正误差均独立复算成原有亮度分数。7 个世界的 frames、pacing、arrivals、feedback、opportunities、freshness 共 42 张表与原回放逐字节相同。只观察整图和加入分块后，15 场这些表及原始内积均逐字节相同。没有把离线收益写回任何一张成绩表。

## 复验

在 `codex/h264-residual-audit` 的 14ed07b 运行。没有开关时不保留投影样本。开启后 E2E 库 126 项通过，3 项按原配置忽略。默认 122 项通过，3 项忽略。另在 [8a89fda](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/8a89fda) 修正排队字节后又增加两列导致的过期断言，原有 72 B 期望保持不变，新增两列取值一起断言。

```bash
w=crates/e2e/bench/ms144/worlds
cargo test --release --locked -p peerdesk-e2e --features h264-residual-audit --lib
cargo run --release --locked -p peerdesk-e2e --features h264-residual-audit --example trace -- --temporal --encode --departures "$w/334295797c62705b.world" /tmp/residual
```

在 lab 分支用[核对脚本](../../scripts/residual_bound.py)重算原误差和上限。脚本还检查分块越细，最优残差不能反而更大。

```bash
d=docs/roadmap/evidence/2026-12-13/residual
python3 -IB -m unittest discover -s scripts -p test_residual_bound.py
python3 -IB scripts/residual_bound.py "$d"/idle/* "$d"/static/* >/tmp/residual-limits.csv
gzip -dc "$d/limits.csv.gz" | cmp - /tmp/residual-limits.csv
```
