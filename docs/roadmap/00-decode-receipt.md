# H.264　被控端能确认哪幅画解码出图

`codex/h264-receipts` 从 `c8c5c3a` 分出。核心查询 `3f12dcc`。只读诊断，沿用双方认证后协商的 `STAGE_TIMING`、既有控制数据报和身份环。未改变编码、网络估计、反馈发送、重传、准入或显示。没有仿真输入。

短暂停顿时，被控端已收到帧确认，且最近一次远端报告说解码出图。**这两条信息可能对应不同的画面。** 确认可以在异步解码完成前到达。反馈只保留较新的完成记录，旧记录可能被替换，数据报也可能丢失。同一台设备重连后，帧号、参考和尺寸还可以全部重复。

## 现有信息能回答的问题

- [控制端解码线程](../../crates/net/src/controller.rs)按实际解码调用生成 `ReceiveDone`。结果分别为 `Picture`、`NoPicture` 和 `Failed`。成功分支先把解码记录交给反馈队列，再调用 `sink.present`。没有线上呈现确认，无法回答是否已刷新到屏幕、用户是否已看见或哪次输入已响应。反向收到数据也无法证明前向现在畅通。
- [发送端](../../crates/core/src/media.rs)只在本会话已协商、存在完整身份且有原始媒体分片实际交网的记录时接受阶段反馈。沿用原逻辑验证帧号、参考、帧头与新旧顺序。普通 ACK、校验片、入队、重复、冲突和迟到旧报均不会刷新诊断。原有合并反馈仍只消费一次。
- [末帧查询](../../crates/core/src/stage_feedback/receipt.rs)只在上述反馈被接受时，给本会话的身份环留下一份精简的帧身份、解码结果和本机接报时间。查询时使用最后发布的帧号，不以发送累计数代替。取消末帧后不回退到环中上一帧。查询不接收调用方传来的旧连接记录，也不消费一次性事件。
- [被控端](../../crates/net/src/host.rs)在媒体循环结束、等待文件和关流之前调用 `MediaSender::last_decode(now)`。原 `HostReport.peer_stage` 仍保留最近一次远端声明及耗时。新增的 `HostReport.last_decode` 专问最后一次发布的画面。它是退出媒体循环那一刻的快照，不会在读取报告时自动更新。新增 Rust 公开字段要求外部使用结构体字面量的调用方同步补齐，线上协议未改。

|末帧结果|可以判断|仍然未知|
|---|---|---|
|`NotNegotiated`|画面会话未启用阶段反馈|远端解码、显示|
|`NoFrame`|没有发布帧，包括不需要画面的会话|没有可问的解码对象|
|`UnknownIdentity`|知道末帧号，但已撤销或缺少身份|该帧如何结束|
|`NotSubmitted`|已发布，尚无原始媒体片交网记录|是否抵达、解码|
|`NoReport`|本帧已交网，尚无匹配声明。若有其他帧的声明，单列其身份|不能区分尚未完成、未送报或反馈丢失|
|`Reported`|远端明确声明这帧有图、无图或解码失败|实际呈现、物理刷新、当前链路容量|

## 年龄只给能证明的区间

解码完成不早于发布，也不晚于被控端收到其报告。只用被控端本机单调时钟，查询时刻减接报时刻给出年龄下界，减发布时间给出上界。交网记录用于确认资格，不把发布当成交网。两端不做绝对时间相减。不使用往返时间的一半，不把 `report_age` 当作整段反馈延迟。旧字段仍给出远端自报的本地驻留时长。本区间不依赖两端时钟走速完全一致。

例如在本机 0 µs 发布，60,000 µs 收报，100,000 µs 查询。年龄在 40,000 到 100,000 µs。用 `Age::within` 询问最近 39,999 µs，答案为否。询问 40,000 µs，答案未知。询问 100,000 µs，答案为是。新窗口不构成策略阈值。查询时间早于接报时刻就不报年龄。已确认帧的原包缓存可能在后续开编时释放，此后只有下界，仍能排除过旧记录，无法证明足够新。

## 反例与复验

1. [核心路由测试](../../crates/core/src/media/tests/stage_feedback.rs)沿用 Tile 分片和真实重组、原始 ACK 与阶段封装，手工构造解码声明，只验协议状态。ACK 解除关键帧等待后，查询仍为 `NoReport`。加入同帧声明才得到解码结果。重报不刷新，另一会话复用完整身份也不继承。下一帧仅发布时为 `NotSubmitted`，提交原片后仍只有上一帧的声明，撤销后为 `UnknownIdentity`。另测无图、失败、时间回退和重新开编释放已确认原包。
2. [真实回环](../../crates/net/tests/peer_stage.rs)使用单机 QUIC 与软件 H.264，独立统计真实解码和呈现回调。40 ms 是测试延时。无图和失败是实际 OpenH264 出图后显式注入的结果。未协商的老端保持零额外阶段字节。另有一项验证控制通道不改变视频序号。
3. [无画面会话](../../crates/net/tests/quiet.rs)先复现把文件或终端用途笼统记成未协商的错误。此处没有画面对象，改为 `NoFrame`。只核对协商用途和结束报告。

Linux x86_64，Rust 1.97.0。限定单核，低优先级，串行测试。下列命令在各自版本的干净工作树运行，离线构建需要先备好锁文件所列依赖。

```sh
export CARGO_TARGET_DIR="$PWD/target" CARGO_BUILD_JOBS=1 CARGO_INCREMENTAL=0
export CARGO_PROFILE_RELEASE_LTO=false CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16
export TOKIO_WORKER_THREADS=2
core='profile.release.package.peerdesk-core.opt-level=0'
net='profile.release.package.peerdesk-net.opt-level=1'
nice -n 10 cargo --config "$core" test --release --locked --offline -p peerdesk-core \
  --lib -- stage_feedback:: --test-threads 1
nice -n 10 cargo --config "$core" clippy --release --locked --offline \
  -p peerdesk-core --lib --tests --no-deps -- -D warnings
nice -n 10 cargo --config "$core" --config "$net" test --release --locked --offline \
  -p peerdesk-net --no-default-features --features soft,terminal --no-fail-fast \
  --test quiet --test peer_stage -- peer_stage_ the_host_reports_what_the_peer_asked_for --test-threads 1
# 下列扩大范围的命令在基准和当前版本都有五项失败
nice -n 10 cargo --config "$core" test --release --locked --offline -p peerdesk-core \
  --lib -- media::tests:: stage_feedback:: --test-threads 1
```

先用新测试确认缺少查询和报告字段，再接入。核心阶段反馈 11 项通过，核心 Clippy 严格检查和修改文件 rustfmt 通过。扩大范围后，用同版本编译器、同优化与断言配置、同批依赖直接重编 `c8c5c3a` 的核心测试。基准 72 过、5 败，当前 74 过、5 败。原 77 项结果逐项相同。五项失败仍在启动放大所需容量的判断，未改变其门槛。

- `ownership_a_raw_narrow_observation_limits_a_still_high_smoothed_posterior`
- `ownership_a_weak_lower_bound_does_not_certify_a_higher_startup_prior`
- `ownership_packet_evidence_uses_the_existing_freshness_boundary`
- `packet_bounds_keep_the_existing_full_size_capacity_boundary`
- `packet_capacity_evidence_releases_an_ack_limited_startup`

网络接入 `6ed8fcd`。五项阶段回环和一项无画面用途通过。只启用软件媒体与终端功能，现有 `browse.rs` 的 `trash_failure_text` 有一项未使用告警。未跑完整工作区、覆盖率、ms144、外网或实机物理显示。环境未提供 crapper、dryer、mutator。本次没有改 E2E 路径。

**下一步。** 若要确认用户是否看到了响应，先在控制端按同一帧号核对解码完成、实际呈现回调与输入代次，加入呈现队列延迟或替换的反例。缺少对应呈现证据就继续报告未知，不用解码耗时调节链路。回退先撤网络报告接入，再撤核心查询，无需切换协议。
