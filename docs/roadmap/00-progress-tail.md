# 00　连续前缀增长时暂缓本次尾片请求，拒绝

独立于单帧窗口实验，从 `d05c889` 开始。仅在 `peerdesk-core/h264-progress-tail` 试验开关打开时作用于逐包模式的 H.264。默认关闭。

## 首次请求与首次进度是两件事

独立提交 `85e6bec` 的 02703/11 首次请求对照发现同一份反馈既能报告已到的原片数，又能列出未到尾片。想先验证已有两份进度且连续前缀仍在增长时，有多少尾片请求可以留到下一次检查。两个来源的时钟不同，发送端只能看到到达的反馈，不能使用仿真里的真实到达。

对原回放的 `feedback.csv` 按发送端的处理时刻排序。取进度高于之前观察到的最大值，且当前帧请求恰为从本次进度号起直到末片的完整后缀，按帧号和片号匹配后续第一次实际重传。对每个原片另按交网序号查真实到达。下表仅作观察，不把归档终点仍未看到达的原片记作永久丢失。

|场景|匹配的补片|窗内未见原片|原片在处理请求时已到|补片在显示后才到|
|---|---:|---:|---:|---:|
|02683/4|60|2|50|57|
|05729/11|93|10|76|80|
|02703/11|164|0|144|160|
|05729/2|90|4|75|85|
|09235/12|0|0|0|0|

`14539c1` 先固定仍在前进的连续前缀请求，原实现对第 2、3 片立即重传，测试失败。首份进度、明确的中间缺口和截断列表均照常补。`33fcdda` 在反馈结算之前判断上述完整后缀，仍向存活时钟及请求计数传入完整报告，暂缓的后缀不消耗本轮补发额度。下次进度不再增长时照常处理。没有更改 10 ms、RTT、排队、重传额度或判丢期限。

40 项定向测试与 Clippy 均通过。扩大筛选后出现**新增失败**。`ownership_a_real_narrow_report_keeps_the_existing_half_resolution_guard` 在 312986 收到首次进度 1，此时并没有补片请求。331361 第二份进度报告到了 2 个原片，同时第一次请求第 2、3、4 片。旧断言要求 3 个补发，实验返回 0。首次进度后的反馈仍可能是第一次真正请求，不能把它当作已补发过的重复请求。这个例子也表明后缀继续增长不能证明余下片已经安全。保留原断言。默认筛选 122 通过、5 个既有失败，开关版 123 通过、6 失败。

## 五场闭环拒绝

[原始输出](evidence/2026-12-13/progress-tail/experiment.csv)使用仓库原世界，箭头从主表指向本实验。只有 09235/12 除 `wall_ms` 外所有字段完全相同，之前的三段静止失守仍在。

|世界|冻结次数|最长等待 ms|重传片数|历史退步项|相对主表退步项|
|---|---:|---:|---:|---:|---:|
|02683/4|16 → 5|906.2 → 625.5|226 → 107|16 → 8|2|
|05729/11|6 → 5|575.8 → 294.1|395 → 250|18 → 6|2|
|02703/11|2 → 1|264.7 → 314.1|266 → 98|5 → 2|2|
|05729/2|9 → 7|535.7 → 435.6|348 → 350|0 → 10|10|
|09235/12|0 → 0|139.8 → 139.8|622 → 622|13 → 13|0|
|合计||||52 → 39|16|

02683 的按帧码率中位从 350 降到 216 kbps，05729/11 从 834 降到 737 kbps。原本不退步的 05729/2 模糊从 14383 增到 21196 ms，帧数从 391 降到 295。即使一个静态前缀中有大量补片在显示后才到，一旦改动发送顺序，同一世界后续的丢包、码率、帧大小和补发需求都会变。

此前 `docs/research/L-framework.md` 第 6.9 节的空洞和超时试验与这次有同一前提，即把当前不确定的缺口归入以后可以慢慢补的尾部。接收端只知道这份反馈生成时哪些片尚未齐，发送端另行决定这份请求是否还能在参考帧的寿命内完成服务。前者继续收片不表示后者已有另一份补片在途。不要靠继续改变等待门槛掩盖这两件事。

## 重跑

在本实验分支根目录用 Bash 运行。展开测试与两份严格比较都保留非零退出码。没有修改主表、冻结表或旧断言。

```bash
cargo test --locked --release -j1 -p peerdesk-core --features h264-progress-tail --lib -- \
  progress_tail media::admission media::flight framecc lost_fragments progress_marks a_whole_frame --test-threads=1
cargo test --locked --release -j1 -p peerdesk-core --features h264-progress-tail --lib -- \
  media:: framecc:: cc::report:: --test-threads=1
lab=$(mktemp -d)
mkdir "$lab/worlds"
ev=docs/roadmap/evidence/2026-12-13/progress-tail
for key in $(tail -n +2 "$ev/experiment.csv" | cut -d, -f1); do
  cp "crates/e2e/bench/ms144/worlds/$key.world" "$lab/worlds/"
done
cargo run --release --locked -j1 -p peerdesk-e2e --features peerdesk-core/h264-progress-tail \
  --example batch -- --jobs 1 --out "$lab/result.csv" "$lab/worlds"
for ref in docs/roadmap/evidence/2026-12-13/pre-fix.csv crates/e2e/bench/ms144/baseline.csv; do
  awk -F, 'NR==FNR {ids[$1]=1;next} $1 in ids' "$lab/result.csv" "$ref" > "$lab/ref.csv"
  python3 -IB scripts/paired-compare.py --strict "$lab/ref.csv" "$lab/result.csv"
done
```
