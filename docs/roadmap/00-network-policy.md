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

## 2026-12-13 独立复验

在不含观看模式的 `v1-codex` 快照 `dcc89f41` 上，以上筛查组 13 通过、5 失败。分支 `v1-codex-accept-green` 依次摘入 `169c2244`、`c55b98f4`、`26602a25`，得到 `7dca966b`。筛查 19 项和全部核心库 551 项均通过。再从 `91af131b` 只取同尺寸整帧服务量的边界用例，筛查 20 项通过。未修改原用例的断言。

新样本可以纠正单纯的确认延迟。如果发现实际丢包或速率受限，还须区分受损的关键帧与后续实测，短突发不足以证明能交付原尺寸关键帧。测试覆盖服务量差 1 B、时间多 1 μs、换尺寸和零时长。

这一步没有解决媒体回归。发行构建复现首图 16.68 dB，首次清晰 1170.968 / 2567.078 ms，静态边缘误差 21.91971。其余回归与 144 场双基线逐项检查继续单独验收，未合入开发主分支。
