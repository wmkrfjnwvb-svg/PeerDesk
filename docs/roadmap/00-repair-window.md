# 原尺寸恢复与首轮补发覆盖范围的交叉回放

2026-12-13，独立分支 `codex/h264-repair-window`，实现 `fe62992`。**两场严格拒绝。** 第 17 帧确实可以少发 23 个补片且不晚显，整场仍多发字节、尾延迟更高。以下只测软件 H.264 普通显示。未启用节奏封顶或同源显示。

- [仅恢复 6d3530e](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/b62c9b5/docs/roadmap/00-scale-window.md)用当前帧完整原片回证，允许本次静止恢复。之前的误超时、错失原尺寸和首图延迟单独保留。
- [仅补发 91318ca](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/a98c7bb/docs/roadmap/00-repair-coverage.md)首次确认中间缺口已获准补发时，尚未覆盖的同帧原片等下一轮请求。其余逐片规则不变。
- 本版两者同时开启。[网络层](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/84c6a9691782ab7123e3e7a0533e1cb381a119cd/crates/core/src/media/network.rs)仅解析一次，完整原片确认不依赖报告右端是否前进。[发送端](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/84c6a9691782ab7123e3e7a0533e1cb381a119cd/crates/core/src/media.rs)先处理确认和原有探测条件，只有本机对账的右端确实前进才把记录移动给[补发扫描](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/84c6a9691782ab7123e3e7a0533e1cb381a119cd/crates/core/src/media/repair.rs)。没有新增数据报、超时或对仿真真值的读取。

## 直接验证第 17 帧

ms-09235 / 12，[仅恢复的逐片决定](evidence/2026-12-13/repair-window/window-requests.csv.gz)与[组合逐片决定](evidence/2026-12-13/repair-window/both-requests.csv.gz)。时间均为回放起点后的 µs。

```mermaid
sequenceDiagram
    participant R as 接收端
    participant S as 发送端
    participant P as 节奏器
    R->>S: 反馈 26 在 920000 生成，945477 才处理
    Note over S: 右端 166 已收到，原片 17 对应序号 161 未到
    S->>P: 原规则排 25 片，组合只排 17 号
    R--xS: 反馈 27 未达
    Note over R: 967390 两版均已显示第 17 帧
    R->>S: 反馈 28 在 960000 生成，组合于 986207 处理
    S->>P: 组合追补 32、48、51、60、61
```

- 两版 866,658 发布的关键帧载荷均为 71,767 B。反馈 26 里原片 23–46 共 24 片原本会被批准，组合版明确记录为 `outside_report`。其中 21 片在反馈返回期间已到，2 片在处理后才到，另 1 片未见到达。最后这一片是分片 32。原版在反馈 26 内已补，组合版到 28 才补。
- 两版总补发从 29 片、34,349 B 变为 6 片、6,887 B。最早一次补片抵达分别为 985,711 和 986,041，均晚于 967,390 实显。该帧收到肯定结算从 1,007,530 提前到 1,006,447。反馈队列估计峰值仍是 38,289 µs。首个打字变化均在 1,066,656 开编，首次实显从 1,094,121 提前到 1,093,442。
- 组合整场有 45 帧、348 项暂缓，其中 294 个原片在报告返回期间已经到达、22 个在处理后才到、32 个未见到达，44 片后来获准补发。数字只描述观察窗口，在线决定没有用到后续到达时间。

## 后续代价在何处出现

[实显与发送端结算](evidence/2026-12-13/repair-window/both-frames.csv.gz)、[反馈](evidence/2026-12-13/repair-window/both-feedback.csv.gz)、[开编机会](evidence/2026-12-13/repair-window/both-opportunities.csv.gz)、[编码记录](evidence/2026-12-13/repair-window/both-encode.txt)。

1. 序号 173 的反馈在 7,545,075 请求并批准第 124 帧的分片 1、2，没有 `outside_report`。7,574,100 由第 124 帧解出第 125 帧并显示。不能说两帧都显示。7,580,000 生成的反馈 176 对两帧均为肯定，但发送端未处理。后续反馈 177 直到 8,067,993 才到。
2. 7,999,920 首次拖动时，发送端已对 124 和 125 判超时，第 126 帧被要求重建。编码器记录 `force_key=true`、候选 QP 43、封顶后 30、允许 45,345 B、编码体 118,928 B、视频载荷 118,934 B。原片 122,230 B、校验 40,800 B、补发 89,992 B，合计 253,022 B。8,033,253 至 8,166,585 的五个采集点都有新变化，全部等关键帧。8,147,247 已实显，8,185,710 才完成反馈确认，8,199,918 才再开编。
3. 组合只开启一次静止探测，28,700,000 开始。最后第 442 帧在 26,699,733 交网，距起探 2,000,267 µs，已经超过原有 2 s 证据有效期。原片中序号 4407 未到，反馈 632 只有空闲确认。回放[测量记录](evidence/2026-12-13/repair-window/both-measures.txt)显示第 442 帧 2/3 判为 TooSmall，探测组 6/8 在 28,766,930 判为 Band，目标仍是 4,957,988 bps。不能据此认为是重复验证仍新鲜的独立下界。也不能从总量中直接扣掉 9,600 B 就声称严格达标。

上述后续差异已经跨过多轮反馈，不能将确认 176 未抵直接归给第 17 帧的改动。

## 单项严格检查

[结果与全部逐项差异](evidence/2026-12-13/repair-window)。表内为 ms-09235 / 12。第 4 种子两组带补发改动的指纹均为 `027426adb3a56359`，相对 v1 退 11 项、相对冻结退 10 项。第 12 种子组合指纹 `19fa2697cafe2c4f`，相对 v1 退 8 项、冻结退 6 项。

|ms-09235 / 12|冻结|v1|仅完整回执恢复|仅首轮补发改动|组合|
|---|---:|---:|---:|---:|---:|
|补发片数|737|622|630|377|474|
|发送 B|8,035,918|6,975,304|6,544,229|6,178,787|6,982,041|
|最长等待 ms|175.1|139.8|168.3|207.0|153.9|
|冻结次数|0|0|0|1|0|
|模糊 ms|1,717|12,063|1,558|11,613|1,338|
|画面延迟 P95 ms|102.4|87.6|109.2|105.9|109.5|

组合版开场仍未达到阶段清晰线，之后 11 次静止的清晰等待依次为 0、0、0、0、14、0、0、0、0、0、13 ms。首达不证明整个停顿持续清晰。本次只在两场交叉验证，不推定其它世界改善。

## 复验

复用两条独立分支已先红的测试。交叉定向 11 项、完整核心 607 项、工作区格式及核心 Clippy 通过。E2E 构建有原有网络库警告。没有修改指标、v1、冻结表、lab 或两组独立实验。

```bash
unset PEERDESK_ESTIMATOR
export LC_ALL=C CARGO_BUILD_JOBS=1 CARGO_INCREMENTAL=0 CARGO_TARGET_DIR="$PWD/target"
export CARGO_PROFILE_RELEASE_LTO=false CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16
cargo test --release --locked -p peerdesk-core --lib -- --test-threads 1
cargo --config 'profile.release.package.peerdesk-e2e.opt-level=3' build --release --locked -p peerdesk-e2e --example batch --example trace
d=$(mktemp -d)
e=docs/roadmap/evidence/2026-12-13/repair-window
b="$CARGO_TARGET_DIR/release/examples"
w=crates/e2e/bench/ms144/worlds
"$b/batch" --jobs 1 "$w"/{4470478e18e2e176,31dbc47f8f2e8a24}.world >"$d/ms.csv"
"$b/trace" --encode --departures "$w/4470478e18e2e176.world" "$d/trace"
python3 -IB scripts/retry_evidence.py "$d/trace" >"$d/retries.csv"
for ref in v1 frozen window coverage; do
  python3 -IB scripts/paired-compare.py --strict "$e/$ref.csv" "$d/ms.csv"
done
```

四次严格对照分别退出 1，退步项合计分别为 19、16、20、12。逐片交叉方法与独立补发实验一致。原始测量摘录来自同指纹的 `run_recorded`，按时间、记录种类、帧或组号、判定、收到和发送数、发送和接收跨度、样本速率、目标速率、首片交网及是否探测记录。发送日志不把仿真真值送回控制器。
