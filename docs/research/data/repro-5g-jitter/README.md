# 复现：1 ms 的逐包抖动让码率控制停在“跟踪”、停下以后从不变清晰（2026-11-29，diskagent 发现，交主会话）

> 2026-12-04：下面的数是 classic-v1 的结果。classic-v1 已经删了，这四个世界文件的 `estimator` 行改成了 `frame-v1`，现在跑出来的是 frame-v1 的结果，不再是下表的数。

世界文件用 `crates/e2e/examples/batch.rs` 跑（`cargo run --release -p peerdesk-e2e --example batch -- <文件>`）。
都是 A3 总体里 `5gophers-driving-1-tmobile` 的第 1 个世界（种子 3234562970989936080），只改了 B 出口（控制端 5G）两个方向的 NR-BPDV 标准差：

| 文件 | B 出口抖动 σ | 码率中位 kbps | 跟踪 ‰ | 应用受限 ‰ | 探测 | 12 次停下里变清晰的 |
|---|---|---|---|---|---|---|
| `pdv-p0.world` | 无 | 9765 | 535 | 401 | 1 | 8 |
| `pdv-p1000.world` | 1 ms | 8160 | 963 | 0 | 0 | 0 |
| `5gophers-driving-1-tmobile-1.world`（总体里的，拟合值） | 3.2 ms | — | — | — | — | 0 |
| `pdv-p5000.world` | 5 ms（RFC 8868 推荐） | 6760 | 962 | 0 | 0 | 0 |

已经排除的（同一个世界，σ = 1 ms，各改一样）：
- A 端上行的 PIE 换成丢尾：不变（PIE 一次也没丢）；
- A 端上行从 11.5 Mbps 加到 50 Mbps：不变，各段最大排队都不到 0.5 ms（没有排队，也是“跟踪”）；
- 只在画面方向加抖动、只在反馈方向加抖动：两种都一样坏。

还没查的：Wi-Fi 的格子局域网段也有 1–2 ms 的同一种抖动，却能变清晰；这个世界和它们的差别是 B 出口的容量是逐秒的轨迹（≥ 30 Mbps）、
上行是合成的蜂窝轨迹。NR-BPDV 的实现（`crates/core/src/path/dir.rs`，串行时间按 `rate_at` 算）看过，没发现问题。
