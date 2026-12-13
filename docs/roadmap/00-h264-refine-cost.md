# H.264 细化的单步开销和停手时钟

## 同一前提的两次失败

前提是连续两次单级细化节省的字节在下一次仍能抵扣，且剩下的编码帧体能代表整个传输成本。

- 只重估成本的 7 场对主版退 34 项，同时改时钟的 7 场退 58 项。两轮分别放行 6 和 8 次额外细化，共 14 次。相同前缀的重复观测也计入次数，不能当作 14 个独立世界。
- 编码器、分片与纠错、补发分别记账。14 帧的原片共 267,194 B，校验 50,400 B，补发 176,665 B。这些帧没有链路丢包。2 帧在算补发之前就已超过细化上限，计入补发后 14 帧都超过等量的链路字节。原上限用于估算帧体，实际交网开销另查。
- 组合版 09401 / 3 第 164 帧、02651 / 9 第 236 帧分别实编 36,237 B、39,404 B，预算 26,918 B、26,530 B。上一次用同一 QP 步长并不保证下一次仍只处理这些区域。禁止直接把局部节省外推给新增区域。编码成本和链路可服务量也要分开判断。保留两个失败分支，后续实验重新查采样范围和交网开销。

## 从哪一次变化开始等

[输入窗口](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/ce41f97/crates/core/src/media/input.rs)将通知、开编、交网、回执分开。发送端只负责把最新本地事件交给任务。编码器的静止时钟、在途字节和发包节奏分别由各自的模块处理。相对 7c224fe，抽取后 89 场的阶段与逐帧表逐字节不变，核心库 630 项通过。

[采集时钟第一版](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/d040b03)仅在线程分离时生效。同步入口又把变化时间写成开编时间，单开时钟与不启用、组合与只改成本的 7 场批量表分别仅墙钟耗时有别。[87bb273](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/87bb273) 在已有通知时保留最后一次本地时刻，直接交图仍用开编时刻。任务快照只传给 H.264，未改限速、预算起点、静止等待阈值或接收端时钟。核心库 631 项通过。

```mermaid
flowchart TD
    A["本地观察到桌面变化"] --> B["发送端保留最新未交付通知"]
    B --> C["开编时一次消费通知"]
    C --> D["采集时刻决定静止起点"]
    C --> E["实际开编时刻决定每帧预算"]
    D --> F{"同源静止满 200 ms 且需要细化"}
    F -->|是| G["按采样 QP 和细节分布估算单步成本"]
    E --> H["链路估计给出单步上限"]
    G --> I{"原估计是否装得下"}
    H --> I
    I -->|是| J["按原规则编帧"]
    I -->|否| K{"最近两个同源单步的范围一致且都有节余"}
    K -->|是| L["扣除较小的节余后再核原上限"]
    L -->|装得下| M["只试一级，清空历史"]
    K -->|否| N["保留原拒绝"]
    L -->|超出| N
    J --> O["真实发包和解码"]
    M --> O
    O --> P["分别记录原片、校验、重传、实显和反馈"]
    N -.-> Q["离线副本独立试编，核对原会话指纹"]
```

## 7 个世界与两种对照

选自 [7dc5c01 的段落配对](evidence/2026-12-13/h264/7dc5c01-idle.csv)中尚未追回的 12 段。每个世界保留完整 33 秒和原种子。比较的是同一组 77 段停手，开场单列。严格退化含所有字段，恢复段的得失另列。以下没有一版达到双重零退化。

|H.264 实验|对 v1 退化项|对冻结退化项|低于 500 ms 段数|对 v1 新过 / 新失|对冻结失守|
|---|---:|---:|---:|---:|---:|
|[历史冻结](evidence/2026-12-13/refine-cost/frozen-ms7.csv)|—|0|25|—|0|
|[主版](evidence/2026-12-13/refine-cost/v1-ms7.csv)|0|68|17|0 / 0|12|
|[移动参考](evidence/2026-12-13/refine-cost/motion-ms7.csv)|0|67|17|0 / 0|12|
|[相邻单步成本](evidence/2026-12-13/refine-cost/ms7.csv)|34|62|22|9 / 4|6|
|[采集时钟](evidence/2026-12-13/refine-cost/clock-ms7.csv)|58|64|17|7 / 7|11|
|[两者同时启用](evidence/2026-12-13/refine-cost/combined-ms7.csv)|58|67|20|8 / 5|8|
|[成本加采样范围](evidence/2026-12-13/refine-cost/coverage-ms7.csv)|23|59|28|11 / 0|6|
|[成本、采样范围和采集时钟](evidence/2026-12-13/refine-cost/coverage-clock-ms7.csv)|54|57|14|4 / 7|11|

[1fc7ff2](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/1fc7ff2) 记录了两次正常细化时都多估的字节。级别不相邻时不沿用。额外放行的帧不产生下一次放行依据。这个版本无法判断上一档只重编了部分区域。[c0db46c](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/c0db46c) 在单级连续细化期间跟踪最粗一级采样点的细节总量。期间源内容没变，原采样都进入下一档，新增的非零细节点只会让总量增大。内容变化、关键帧、跨级或缺少采样均失效。编码日志单列第一步的 `step_first_bytes` 与 `step_detail`。即使原范围未变，下一次的真实残差仍有不确定性。

02605 / 1 第 7 阶段从 9,999,900 µs 开始。只改成本时第 121 帧在 10,500,957 µs 达 38.24 dB，用时 501.057 ms。采集时钟从 9,966,567 µs 计，第一帧细化提早 33,333 µs，达到同一画质用时 472.657 ms。这时第 121 帧按原规则即可发出。组合版在第 122 帧又多发 16,776 B 码流，原来的 1 次冻结变成 2 次。核对采样范围后，第 120 至 121 帧的细节量从 87,206 增至 169,773，第 122 帧不再用旧成本放行。整场仍有 321 ms 最长等待，主版为 288 ms。

## 独立试编和重放

[eaf0b12](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/eaf0b12) 的 [副本](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/eaf0b12/crates/media/src/refine_audit.rs)只在单线程软件回放中启用。正式编码的每次提交都同步交给尚未使用的副本，逐次核对码流、帧型与 QP。正式编码器拒绝下一步时，选一个副本用同一输入降一级 QP，记录实际帧体长度并销毁该副本。试编不进入网络或画质评分。机器用时另计，副本使回放变慢。

[33 次拒绝](evidence/2026-12-13/refine-cost/attempts.csv)中，28 次试编能放进上限，5 次真实超支。7 场主会话指纹全相同。首个不同决策与正式放行可直接配对的 5 次均同一时刻、同一帧号、同一档 QP、同一字节数。6 次保持拒绝。22 次比较前已经发生其他分歧，不再用原副本推断新轨迹。严格检查计时字段，仅排除机器耗时。

[14 帧线上分解](evidence/2026-12-13/refine-cost/step-wire.csv)列出每个世界的发送、反馈、真实到达和确认。首次补发请求生成时均为已收到连续前缀，接收端尚未看到中间缺洞。13 帧最后一个补发包交网时，接收端已收齐所有原片。真实到达仅用于离线核查。不能假定发送端处理请求时知道哪片后来抵达。

从本记录所在的 lab 分支运行以下命令。比较器故意在发现退化时返回非零。

```bash
d=docs/roadmap/evidence/2026-12-13/refine-cost
python3 -IB scripts/refine_evidence.py "$d"/{control,audit,model} > /tmp/refine-evidence.csv
cmp /tmp/refine-evidence.csv "$d/attempts.csv"
python3 -IB -m unittest discover -s scripts -p test_refine_evidence.py
python3 -IB scripts/paired-compare.py "$d/v1-ms7.csv" "$d/coverage-ms7.csv" --strict
python3 -IB scripts/paired-compare.py "$d/frozen-ms7.csv" "$d/coverage-ms7.csv" --strict
python3 -IB scripts/ms144_origins.py idle "$d/frozen-ms7.csv" "$d/coverage-ms7.csv" --previous "$d/v1-ms7.csv"
```

从代码分支 c0db46c 运行以下命令。原成本版用 1fc7ff2，时钟及未限制范围的组合版用 87bb273。只看时钟时用 `h264-change-clock`，组合时用 `h264-change-clock,h264-refine-model`。独立副本回放用 eaf0b12。所有批量表都使用 `--temporal`。

```bash
w=crates/e2e/bench/ms144/worlds
keys=(0c59f54295a50112 1ed9306e2831ab8d 334295797c62705b 4470478e18e2e176 5d2fa60ceb5ae77d d1f133601f891839 fb28efb80592d422)
worlds=()
for key in "${keys[@]}"; do worlds+=("$w/$key.world"); done
cargo test --release --locked -p peerdesk-media --features h264-refine-model --lib -- refine_model
cargo run --release --locked -p peerdesk-e2e --features h264-refine-model --example batch -- --temporal --jobs 1 --out /tmp/refine-ms7.csv "${worlds[@]}"
cargo run --release --locked -p peerdesk-e2e --features h264-refine-model --example trace -- --temporal --departures --encode "$w/334295797c62705b.world" /tmp/refine-one
cargo build --release --locked -p peerdesk-e2e --features h264-refine-audit --example refine_cost
target/release/examples/refine_cost "$w/334295797c62705b.world" 6
```

## 全部 144 场的检验

[完整结果](evidence/2026-12-13/h264/c0db46c-ms144.csv)保留相同世界、随机种子和 `--temporal`。单线程 144 场均完成，未改 `sharp_ms`，开场不计入其后 1,584 段。停手后要严格早于 500 ms，缺失算失败。

|比较对象|此前通过|额外通过|丢掉的通过|本版通过|严格退步项|涉及场次|
|---|---:|---:|---:|---:|---:|---:|
|冻结|478|47|20|505|934|124|
|v1|497|23|15|505|388|69|
|7c224fe|500|20|15|505|389|69|

[配对](evidence/2026-12-13/h264/c0db46c-idle.csv)中原始 15 段退步追回 9 段，其中 3 段在稳定版就已追回。另有 14 段相对于冻结才出现的新损失。对 v1，59 场发送量增加，48 场补发次数上升，27 场画面延迟 P95 退步，17 场冻结次数增加。小集里没有丢掉主对照的 500 ms 通过项，不能外推到全表。拒绝合入。

在 `c0db46c` 用以下命令生成整表，结果复制到 lab 工作树后复核。

```bash
cargo run --locked --release -p peerdesk-e2e --features h264-refine-model --example batch -- --temporal --jobs 1 --out /tmp/refine.csv crates/e2e/bench/ms144/worlds
v=crates/e2e/bench/mmsys-startup/observations/replay-4fc78650/ms144.csv
b=crates/e2e/bench/ms144/baseline.csv
python3 -IB scripts/ms144_origins.py idle "$b" /tmp/refine.csv --previous "$v"
for base in "$v" "$b"
do
    python3 -IB scripts/paired-compare.py "$base" /tmp/refine.csv --strict
done
```
