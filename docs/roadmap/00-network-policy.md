# 00 分辨率升档中的容量证据

## 研究与复现

2026-12-12 在客户端合并检查中发现 5 个核心用例失败。另在 `v1-codex-network-policy` 的父提交 `d8f70ed` 核对 `crates/core` 与界面包 `15ba745` 无差异，再独立复现相同 5 个失败，筛查组 16 通过、5 失败。

- `packet_capacity_evidence_releases_an_ack_limited_startup` 与 `packet_bounds_keep_the_existing_full_size_capacity_boundary`。关键帧送达用时包含等待确认与修复。旧逻辑设置的 539,297 bps 限制一直保留，后续证据达到当前画面原尺寸门槛 599,040 bps 仍未解除。
- `ownership_a_weak_lower_bound_does_not_certify_a_higher_startup_prior`。960 kbps 的逐帧下界，不能给 21 Mbps 的起始目标背书。
- `ownership_a_raw_narrow_observation_limits_a_still_high_smoothed_posterior`。新观测只有 240 kbps，平滑结果仍高，只有完成确认的新关键帧错误地升档。
- `ownership_packet_evidence_uses_the_existing_freshness_boundary`。收到完成确认时，上一帧的逐包测量可能已经过期。

## 设计

`FrameCc` 为最近一次实际采纳的原始画面样本保留帧号、最后发送时间、采纳时间和采样速率。发送跨度过短时，按计划节奏形成的速率只可触发探测，不能独立证明可以撤掉原有关键帧限制。测量和完成确认分开，调试记录被消费不应改变决策。

控制器有了更新的关键帧、但只收到完成确认时，动态升档的预算取目标与前次有效原始样本的较小值，按原发送时间判过期。实际测到后续独立媒体帧且满足原画面阈值时，才临时允许撤销完成速率限制。新关键帧清除特许，原估算传输时长和静止补清晰规则保留。既有单包、旧端和批量读取的防护用例仍须通过。

## 工作记录

`169c224` 位于独立分支 `v1-codex-network-policy`。定向 22 项、核心库 548 项通过，包括新加的期限、换帧、未确认关键帧与 1 bps 边界检查。未修改原有用例期望值。

```sh
cargo test --locked -p peerdesk-core --lib -- media::tests::ownership_ media::tests::packet_ scale::tests
cargo test --locked -p peerdesk-core --lib
```

配对验收同时保留界面包对应代码的实际复跑，以及仓库原有固定基线。任一场景退步须继续分析。尚未据单测结果批准合入。
