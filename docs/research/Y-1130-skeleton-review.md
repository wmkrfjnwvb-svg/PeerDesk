# flow 骨架 ub-mode 审查（`flow-skeleton` @ `0145bb8`，只读）

范围：`crates/core/src/flow/` 下全部 31 个文件，共 1336 行。下文路径都相对这个目录，`cc/`、`pacer.rs`、`transport.rs` 相对 `crates/core/src/`。

标准：ub-mode（只拿来当审查标准，没有执行里面的操作）、仓库根目录 `CLAUDE.md` 的工程规则和“审查”一节。
对照的设计：`docs/research/Z-skeleton.md`（10 分钟前的提交 cfdb064）、`Z-framework-thinking.md` §2/§3/§5/§6/§9/§12/§13、`Z-gcc-rebuild-plan.md`。

怎么审的：
- 逐个文件读完；
- 拿同一个 crate 里已有的 `cc/`、`pacer.rs`、`transport.rs`、`cpu.rs` 对照，看有没有重复；
- 用 grep 查 `flow` 有没有调用方：除了它自己的测试，没有；
- `cargo test -p peerdesk-core --lib flow::`（用了指定的 `CARGO_TARGET_DIR`）：3 个测试全过；
- `cargo clippy -p peerdesk-core --all-targets`：没有告警；
- crapper、dryer、mutator 这里没有，相关几条是人工判断，已经标出来。

---

## 结论先行

1. **和自己 10 分钟前定的计划相反**：
   - `Z-skeleton.md` §1 写“网络：`cc/` 的 GCC，原样”，`Z-gcc-rebuild-plan.md` 写“`cc/` 已有的直接用”，第 1 步是“把 `cc/` 接进新链路”；
   - 这个提交却另写了一套**空的** GCC（`net/` 下 9 个文件）、节奏器、反馈、组帧和纠错；
   - 同一个 crate 里于是有了两份 `SentPacket`、`PacketResult`、`ProbeCluster`、`Usage`、`PacketKind`、`Pacer`，字段还互不兼容；
   - 加上 classic-v1，现在一共有三套网络控制。（F1）
2. **测试证明不了提交信息说的事**：
   - 大测试有一半断言钉的是空实现的常数；
   - 量尺的 6 个时间点是测试自己写的，和链路自己算出的显示时刻对不上（14 ms 对 20 ms）；
   - 把几个关键函数掏空，测试照样过。（F2）
3. **量尺本身有两个语义错**：
   - 文档说记“最后一个包”，代码记的是第一次；
   - 跨发送端、接收端两个时钟直接相减，负数被饱和成 0，静默吞掉。（F3）
4. **数据形状有几处现在就错了，等填算法时会出错**：
   - 探测包不带组号（`CLAUDE.md` 原文举的就是这个反例）；
   - 反馈表达不了丢包，发送端的发包记录没有上限；
   - 一个序号同时管带宽估计和重传；
   - 发出时刻在进节奏器之前就定死了。（F4–F7）
5. **一个决定分在多处**：
   - 在途量有 3 个来源，2 处对它反应；
   - 帧率上限在 3 处定；
   - `EncodeParams` 的写入者和设计不符，导致 QP 上限适配策略动不了；
   - CPU 信号同时给了不足信号和适配；
   - 节奏速率和 `cc/` 是两个值；
   - 用户码率上限没有任何代码读。（F8）
6. **做得好的地方**：
   - 纯逻辑，时间由调用方传入；
   - 单位用新类型；
   - 两个关键输出靠私有字段，只能在本模块构造；
   - 网络层不依赖策略层；
   - 查询不改状态；
   - 状态用枚举建模；
   - lint 全过；
   - 每个模块写了和 WebRTC 的对照表；
   - 没有调用方，随时可以撤回。

---

## 逐条对照 ub-mode

### First Make it Work

#### Laziness Protocol（一个决定只在一处；做最小的改动）
- 符合：每个子模块只回答一个问题，并在文档里写明（`net/mod.rs:6-15`、`send/mod.rs:3-14`、`recv/mod.rs:3-10`）。
- 违反：
  - **F1**：另写一套 GCC 和传输组件，没有复用 `cc/`；
  - **F8**：在途量、帧率上限、`EncodeParams`、CPU 信号、节奏速率、目标码率的合成，各在多处决定；
  - 改动量：骨架设计是 6 个位置，代码按 WebRTC 的类列表建了 27 个组件，加 1336 行、删 0 行，不是最小改动。

#### Foundational Thinking（先把数据形状定对；先做对后面每一步都有用的事；有并发写入时不共享状态）
- 符合：先定类型和接口、后写算法的方向是对的，`NetworkUpdate`、`EncodeParams`、`Phase`、`Deficit` 先于逻辑出现。
- 违反：
  - 数据形状：F4、F5、F6、F7、F10、F11；
  - “先做对后面每一步都有用的事”：设计里排第 0 步的量尺，没有接进链路，也没有接进 e2e（F2、F3）；
  - 并发：F13，三条执行路径共用一个可变结构。

#### TDD（先写会失败的测试）
- 从单个提交看不出测试是不是先写的（列入“拿不准”）。
- 现在的断言大多不会因为“行为错了”而失败，只会因为“空实现被填上”而失败（F2）。
- ub-mode 的“诚实的测试写不出来，就别写坏测试”：钉空实现常数的那些断言就属于坏测试。

#### Redesign From First Principles（不往旧设计上硬加新需求；想清楚从头会怎么做，再分块交付）
- 符合：
  - 开了新目录，没有往 `media.rs`、`estimator.rs` 上继续打补丁；
  - 和旧链路并存，可以分块交付。
- 违反：
  - 重新设计（`Z-framework-thinking.md` §4）明确写了哪些“复用”（`cc/report.rs`、`aimd`、重传、组帧），骨架没有执行这些决定（F1）；
  - 偏离设计的理由也没有写进文档。

#### Attack the Premise（两次修复卡在同一道门槛时，先找出共同前提）
- 不适用：这次没有修复失败。

#### Subtract Before You Add（先减后加）
- 违反：什么都没减，同时加了 `cc/`、`pacer.rs`、`transport.rs` 已有组件的空壳副本（F1）。
- 删除旧链路排在设计第 4 步，这本身是计划好的，不算违反；但新加的副本不在计划里。

#### Outcome-Oriented Execution（瞄准能检查的终点；中途断开要事先计划、可以撤回）
- 符合：`flow` 没有任何调用方（grep 确认），中途断开可以撤回。
- 违反：
  - `Z-skeleton.md` 写的“跑通标准”是：e2e 报告里出清晰度、延迟两个指标；`lan_replica` 上码率不塌；出测试包。
  - 这个提交离其中任何一条都没有更近一步。
  - 在空 GCC（固定码率）上，“码率不塌”是平凡成立的，检查不出任何东西。

#### Build the Lever（不是一眼能看出来的事，造工具去做）
- 不适用，只有一条建议：设计 §12.1 不变量 2（“同一串包，换策略，网络层输出不变”）在骨架阶段最容易写成通用的测试夹具，现在没有。

#### Architecture / Model the Domain（让非法状态写不出来；维护术语表）
- 符合：
  - `Phase`、`ContentState`、`Deficit`、`Usage`、`QueueCause`、`Admit`、`PacketKind` 都是枚举，没有用布尔或整数凑；
  - `match` 都没有通配。
- 违反：
  - **F10**：状态没有时限或起始时刻；
  - **F11**：`Deficit` 表达不了“网络和 CPU 同时不够”；
  - **F4**：探测包不带组号；
  - **F16**：没有术语表，同名不同义的类型在同一个 crate 里有 6 对。

#### Boundary Discipline（数据在入口检查，进来后就信任；业务逻辑放在纯函数里）
- 符合：业务逻辑都在纯函数里，不做 IO，不读时钟（全部文件）。
- 违反：
  - **F15**：用户设置号称“在入口解析一次”（`config.rs:1`），但类型允许 0 帧率、超范围的 QP；
  - 结果在内部打补丁：`send/encoder.rs:78` 用 `.max(1)` 静默改成 1 帧。

#### Type System Discipline（非法值写不出来；外部数据只解析一次；不压制编译器）
- 符合：
  - `Bps`、`Bytes` 是新类型（`types.rs:5-11`）；
  - `NetworkUpdate`（`net/mod.rs:31-38`）和 `EncodeParams`（`send/encoder.rs:9-17`）的字段私有；
  - 没有 `#[allow]`，clippy 没有告警。
- 违反：
  - **F9**：取出来的目标码率是裸 `Bps`，任何地方都能造一个塞给编码参数；
  - **F3**：两个时钟用的是同一个 `Time` 类型；
  - **F15**：QP、千分比、帧率都用宽整数。
- 参数名加 `_` 前缀，是空实现的常规写法，不算压制编译器。

#### Make Operations Idempotent（做两次、做一半崩溃，结果都一样）
- 符合：
  - 重复的反馈第二次对不上就忽略（`net/feedback.rs:24`）；
  - `KeyframeRequester::take` 只报一次；
  - `FrameTimes::mark` 第一次记下的为准。
- 违反：**F5**，反馈被 `take()` 取走后，那份反馈丢了，这些到达记录就永远没了，发送端对应的记录也永远不清。

#### Separate Before Serializing Shared State（不需要同一份可变数据就各给一份；需要就只许一个写入者，并用结构强制）
- 违反：**F13**。

### Then Make it Right

#### Fix Root Causes（复现、修根因；只挡住崩溃的防护不算修复）
- 新代码，没有要修的 bug。
- 但有两处“挡住而不是消除”：
  - `send/encoder.rs:78` 的 `.max(1)`：非法帧率本应在类型上就写不出来；
  - `measure.rs:68` 借 `Time::since` 的饱和，把跨时钟的负差吞成 0（F3）。

#### Sequence work into verifiable units（做完一小块、检查一块，再做下一块）
- 这一块能检查的只有 3 个单元测试，而且主要检查的是测试自己接的线（F2）。
- 没有用 `Z-skeleton.md` 定的检查方式（e2e 两个指标）来验证。

#### Test Behavior, Not Implementation（像使用者那样调用，检查使用者看到的结果；所有函数都返回空也能过的测试要扔掉）——F2
- 符合：
  - `send/encoder.rs:96-130` 检查每帧上限 = 码率 ÷ 帧率、限制生效，是真实行为；
  - `measure.rs:83-100` 检查各段用时、第一次记下的为准，也是真实行为。
- 违反：
  - `mod.rs:32-107` 那个“走完整条链路”的测试，大半断言在钉空实现；
  - 量尺的数是手写的；
  - 掏空关键函数后仍然能过。

#### Crapper（人工估计，没有运行工具）
- 所有函数的圈复杂度 ≤ 2，就算完全不覆盖，CRAP 最高也只有 6，低于 10。符合。

#### Dryer（人工估计，没有运行工具）
- 模块内部：`measure.rs:36-45` 的 `slot` 和 `measure.rs:49-58` 的 `at` 是同一张“阶段 → 字段”对照表写了两遍。lint 强制 `match` 不能通配，所以漏改会编译失败，风险低。
- 跨模块：和 `cc/`、`pacer.rs`、`transport.rs` 是**概念和名字的重复**，不是文本重复（见 F1 和“删、并”一节）。这是主要的重复。

#### Mutator（人工推演，没有运行工具）
- 下面这些改动，`flow::` 的 3 个测试都还会通过（推演结论，没有实际运行）：
  - 清空 `GoogCc::on_feedback` 或 `GoogCc::on_sent` 的函数体；
  - `TransportFeedbackAdapter::on_feedback` 直接返回 `Vec::new()`；
  - 清空 `SendSide::on_encoded`；
  - `ReceiveSide::on_packet` 不调用 `nack.on_packet`；
  - `GoogCc::on_interval` 什么都不做。
- 死代码：
  - 整个 `flow` 没有调用方，在产品里全是死代码；
  - 从没构造过的枚举成员有：`Phase::Startup/Migrating`、`Usage::Over/Under`、`QueueCause::External/Jitter`、`ContentState::Still/Light/Video`、`Deficit::Network/Cpu`、`Admit::Skip`、`PacketKind` 里除 `Video` 以外的全部、`Preference::Quality/Smooth`。
  - 作为骨架里的“位置”，可以先留着，但要有填它们的时间表。

#### Refactoring（钉住现有行为、改结构、证明行为没变）
- 不适用（新代码）。

### Practice

- **Keep a Log**：
  - 提交信息写了做了什么、拿什么证明（3 个测试、clippy）；
  - 没写为什么偏离 `Z-skeleton.md`；
  - `Z-skeleton.md` §3 要求的“动作日志（做了什么、为什么、数据）”没有写进 docs（grep 不到任何关于 flow 代码的记录）。
- **Commit and Push**（F17）：
  - 一个提交 31 个文件，骨架作为一个单元还说得过去；
  - 但代码提交带了 `[skip ci]`，`CLAUDE.md` 只让纯文档提交这样做；
  - 99% 覆盖率门槛和 e2e 都没跑。
- **Guard the Context Window / Worktree Cleanup**：从代码看不出来，不评。

---

## 发现详述（按严重程度）

### F1【严重】没有用 `cc/`，另写了一套空的 GCC 和传输组件；同名类型重复，而且互不兼容

- **位置**：
  - `net/` 全部 9 个文件；
  - `types.rs:32-74`（`SentPacket`、`FeedbackItem`、`PacketResult`、`ProbeCluster`）；
  - `types.rs:15-30`（`PacketKind`）；
  - `net/delay.rs:8-15`（`Usage`）；
  - `send/pacer.rs`；
  - `recv/feedback.rs`、`recv/buffer.rs`、`recv/nack.rs`、`send/fec.rs`、`send/history.rs`。
- **对照（已有的代码）**：
  - `cc/report.rs:32-62`：`PacketKind{Media, Retransmit, Probe(u32)}`；`SentPacket{seq: u32, send_time, size: u32, kind}`；`PacketResult{sent, recv_time}`；
  - `cc/report.rs:168` `ArrivalRecorder`、`:236` `SendHistory`（保留 10 秒，带 `in_flight()`）；
  - `cc/probe.rs:47` `ProbeCluster{id, target_bps, packets}`；
  - `cc/delay.rs:46` `Usage`；
  - `pacer.rs:95` `Pacer`（有优先级，有 `push_probe`）；
  - `transport.rs:344` `Reassembler`（带 `missing()`）、`transport.rs:81/121` 纠错。
- **违反的原则**：
  - One decision lives in one place；
  - Subtract Before You Add；
  - 最小改动；
  - `Z-skeleton.md` §1“网络：`cc/` 的 GCC，原样”；
  - `Z-gcc-rebuild-plan.md` 第 1 步“把 `cc/` 接进一条新的发送链路……和旧链路并存、用开关选”；
  - `CLAUDE.md`“和常规不同的地方要有理由，写在注释或文档里”。
- **后果**：
  - 现在有三套网络控制：`estimator.rs` 的 classic-v1、`cc::Gcc`、`flow::net::GoogCc`。
  - 两套类型对不上：序号一个是 u32、一个是 u64；大小一个是 u32、一个是 `Bytes(u64)`；探测一个带组号、一个不带。以后要么写转换层，要么把 `cc/` 的逻辑抄进 `flow/net`。抄过去的两份会各自演化，以后改了一份忘了另一份。
  - 节奏速率在两处定，而且数值不同：`cc/mod.rs:35` 是目标 × 1.1；`net/mod.rs:144` 是 × 1.0（见 F8e）。
  - 骨架设计的“跑通标准”在空 GCC 上没有意义：固定 8 Mbps 时“码率不塌”是平凡成立的；真接进会话，窄带上就是没有拥塞控制。
- **改法方向**：
  - `flow/net` 只保留 `NetworkController` 接口，加一个包装 `cc::Gcc` 的实现（再加一个“固定码率”实现作对照，`Z-skeleton.md` 提过）；
  - 类型直接用 `cc::report` 的；
  - `send/pacer` 换成 `crate::pacer::Pacer`；
  - `recv` 用 `cc::report::ArrivalRecorder` 和 `transport::Reassembler`；
  - `flow` 只新建 `cc/` 里没有的东西：SendGate、策略层、`EncodeParams`、量尺；
  - 如果确实要全新写，就把偏离的理由写进 `Z-skeleton.md`，并且是把 `cc/` **移进** `flow/net`，不是复制一份。

### F2【严重】“走完整条链路”的测试大半钉的是空实现，量尺的数是测试自己写的

- **位置**：`mod.rs:32-107`。
  - `:45-54` 断言“目标不变、不探测、不限在途”；`:66` 断言纠错为 0；`:93` 断言 `resend(&[1]) == [1]`；`:103` 断言收到反馈后目标仍是 8 Mbps。这些全是空实现的常数。
  - `:104-106` 手写“解码 17 ms、显示 20 ms”，再断言总延迟 20 ms；可链路自己在 `:87-90` 算出的显示时刻是 14 ms（`frames.render_at` 的结果）。
  - 各阶段的时间都是测试调 `times.mark` 打的，`SendSide` 和 `ReceiveSide` 一个时间点都不产生。
- **违反的原则**：
  - Test Behavior, Not Implementation（“所有函数都返回空也能过的测试要扔掉”）；
  - `CLAUDE.md`“测试测的是真实行为，不是为了让数字过关”“不要被自己造的测试数据骗”；
  - `Z-framework-thinking.md` §14“测试钉数值”正是这次重新设计要去掉的毛病。
- **后果**：
  - 提交信息说“一帧能走完整条链路……各阶段打时间”，实际证明的只是测试自己把线接上了；
  - 掏空 `GoogCc::on_feedback`、`TransportFeedbackAdapter::on_feedback`、`SendSide::on_encoded`，测试仍然通过；
  - 以后每填一个组件，都得改这个测试里和行为无关的断言；
  - 测试里的量尺数和链路输出互相矛盾，这正是“被自己造的数据骗”的开头。
- **改法方向**：
  - 只留行为断言：帧到了接收端；反馈条数 = 发出的包数；每帧上限 = 码率 ÷ 帧率；
  - 删掉钉常数的断言，`times.total_us` 那条和 `measure` 自己的测试重复，也删掉；
  - 让 `SendSide` 和 `ReceiveSide` 自己打时间点（或者把时间返回给调用方），量尺的数从链路来；
  - 补设计 §12.1 的不变量 1、2（见“缺什么”）。

### F3【严重】量尺：“最后一个包”记成了第一个；跨两个时钟相减，负数静默变 0；少了“放行”阶段

- **位置**：
  - `measure.rs:14-17`：`Sent` 的文档是“最后一个包发出”，`Arrived` 是“最后一个包到达”；
  - `measure.rs:60-63`：`mark` 只记第一次；
  - `mod.rs:78-86`：每个包都调一次 `mark`；
  - `measure.rs:67-69`：`span_us` 用 `Time::since`，`time.rs` 里这个函数是饱和减法；
  - `types.rs:38`（发送端时钟）和 `types.rs:53`（接收端时钟）用的是同一个 `Time` 类型；
  - `measure.rs:3` 写“仿真和真机日志用同一份代码”；
  - `measure.rs:9-22` 只有 6 个阶段，`Z-skeleton.md` §1 列了 7 个（少了“放行”）。
- **违反的原则**：
  - Model the Domain；
  - Type System Discipline（两个时钟域没有区分）；
  - Fix Root Causes（饱和掩盖了错误）；
  - `CLAUDE.md`“量尺先要分得出好坏”“不静默降级”。
- **后果**：
  - 多包的大帧（切窗口、滚动），“发出”和“到达”记的是第一个包的时刻，发送和排队用时被低估，而这正是卡顿归因最需要量准的那一段。现在测试里两个包时刻相同，所以测不出来。
  - 真机上发送端、接收端时钟没有对齐（`cc/report.rs:59` 自己就写了“只能看差值”）：“发出 → 到达”“采集 → 显示”要么是任意数，要么被饱和成 0，日志里看不出错。
- **改法方向**：
  - 每个阶段明确“取首”还是“取末”（例如 `mark_first`、`mark_last`，或让 `Stage` 自带规则）；
  - 两端各自一张时间表，跨端用明确的换算（比如按往返时间对齐，并写明误差），不要直接相减；
  - 给接收端时钟单独一个类型；
  - 加“放行”阶段。

### F4【高】探测包不带组号，探测结果只有一个数

- **位置**：
  - `types.rs:27`：`PacketKind::Probe` 没有组号；
  - `types.rs:68`：注释写“结果按组号认领”；
  - `net/probe.rs:29-32`：结果是 `Option<Bps>`；
  - `net/mod.rs:121-131`：这个结果同时传给了 `delay` 和 `estimate`。
- **违反的原则**：
  - 先定对数据形状；
  - `CLAUDE.md` 审查一节原文：“时序（例如反馈不带组号时结果错配）”；
  - 设计 §5 的 `ProbeOutcome{Confirmed{at_least}, Denied{estimate}, TimedOut, Aborted}`；
  - 设计 §8.3“每次探测都带组号，结论只有四种”。
- **后果**：
  - 填 `ProbeBitrateEstimator` 时分不清包属于哪一组，两组探测重叠或者迟到时，结果会错配；
  - `Option<Bps>` 只能表达“拿到一个数”，正是设计要废掉的“拿到结果就 set_rate”；`Confirmed` 应该只能抬高码率，`Denied` 才能压低，现在的类型做不到这个区分。
- **改法方向**：
  - 改成 `PacketKind::Probe(ProbeId)`（`cc/` 已经是 `Probe(u32)`）；
  - 结果用 `ProbeOutcome` 枚举，只交给一个读者。

### F5【高】反馈表达不了丢包；发送端的发包记录没有上限；反馈丢了数据就没了

- **位置**：
  - `recv/feedback.rs:14-19`：只产生 `arrived: Some(..)`；
  - `types.rs:47-54`：反馈是“序号 + 可选的到达时刻”的列表，没有“这一段序号”的概念；
  - `net/feedback.rs:10`、`:15-17`：`HashMap` 只增不减，只有对上的才删，没有过期；
  - `recv/feedback.rs:22-24`：`take()` 取走就清空。
- **违反的原则**：
  - 先定对数据形状；
  - Make Operations Idempotent（一份反馈丢了，结果就不同了）。
- **后果**：
  - 接收端不知道哪些序号缺了，丢包检测永远看不到丢包；
  - `pushback` 靠 `on_acked` 把包从在途里减掉，丢了的包永远在途，以后拥塞窗口会卡死；
  - 每丢一个包、每丢一份反馈，`HashMap` 就永久多一项，长会话加上 Wi-Fi 丢包，内存一直涨；
  - 这里比现有代码退步了：`cc/report.rs` 用“起始序号 + 到达数组”天然表达丢包，`SendHistory` 保留 10 秒，“报告丢了也能在下一份里对上”。
- **改法方向**：直接用 `cc::report::{ArrivalRecorder, ArrivalReport, SendHistory}`。

### F6【高】一个序号既管带宽估计又管重传

- **位置**：
  - `types.rs:36`：只有“传输层序号”；
  - `recv/mod.rs:43`：NACK 按这个序号记；
  - `send/history.rs:10`：重传也按这个序号。
- **违反的原则**：先定对数据形状；`CLAUDE.md`“一个信号只表示一件事”。
- **后果**：
  - 重传如果沿用原来的序号：发送端的发包记录被覆盖，带宽估计分不清哪次是原包、哪次是重传；
  - 重传如果拿新序号：接收端的 NACK 等的是旧序号，缺口永远补不上，会一直重复请求；
  - WebRTC 把传输层序号和媒体序号分开，现有 `transport.rs` 用的是（帧号，分片号）。
- **改法方向**：`SentPacket` 带两个号，传输层序号只给反馈和带宽估计，媒体序号（或帧号 + 分片号）给 NACK 和重传。

### F7【高】发出时刻和“应用受限”标记在进节奏器之前就定死了

- **位置**：
  - `types.rs:37-44`（`at`、`app_limited` 的注释写“发的那一刻……发包时定下”）；
  - `send/pacer.rs:18-25`：原样进、原样出；
  - `mod.rs:69-76`：调用方入队时就填了 `at` 和 `app_limited`。
- **违反的原则**：先定对数据形状；实现和注释一致（`CLAUDE.md` 审查一节）。
- **后果**：
  - 节奏器一旦真的开始控速，`at` 就是入队时刻而不是上线时刻，延迟梯度的发送间隔全错；
  - `app_limited` 按入队那一刻判，不是注释说的“发的那一刻节奏器空”。
- **改法方向**：
  - 节奏器队列里放“待发包”（没有时刻）；
  - `next(now)` 出队时才生成 `SentPacket`：`at = now`，`app_limited` 按出队那一刻队列空不空、有没有帧在等来判。

### F8【高】一个决定分在多处

- **a. 在途量有 3 个来源、2 处反应**：
  - 来源：`net/pushback.rs:11-14` 自己记；`send/mod.rs:79` 由调用方传进 `in_flight`；`cc/report.rs:282` 还有一份；
  - 反应：`net/mod.rs:141` 在途多了就压码率，`send/drop.rs:24-30` 在途多了就拦帧；
  - 违反“一个信号只有一个读者”（设计 §2.2）；
  - 后果：两处的数可能不一致，两处一起反应会叠加；
  - 方向：在途量只由一处记，设计 §4.2 说的是 SendGate 管在途上限和对编码器回压，`pushback` 应该并进 `drop`。
- **b. 帧率上限在 3 处定**：
  - `SendSide::new` 的 `fps`（`send/mod.rs:61`）、`UserConstraints.fps_cap` 经 `Restrictions.max_fps`（`config.rs:23`、`send/adaptation.rs:47`）、`decide` 里再取小、再保底（`send/encoder.rs:74-79`）；
  - 方向：帧率范围（用户上限、刷新率）只算一次，由适配策略在范围里挑。
- **c. `EncodeParams` 的写入者和设计不符，QP 上限没有主人**：
  - `mod.rs:9`、`send/encoder.rs:3` 写“只能在 `send::encoder` 构造”；设计 §2.1 和 `Z-skeleton.md` §3 写“只能由适配策略构造”；
  - `qp_max` 固定在 `EncoderSettings` 里（`send/encoder.rs:59-69`），`Restrictions` 里没有 QP 上限（`send/adaptation.rs:13-20`）；
  - 可是 `send/adaptation.rs:2-4` 说帧率、分辨率、QP 都由适配策略动，降级表第一步就是“QP 升到上限”；
  - 后果：适配策略表达不了自己的第一步，填的时候要么改结构，要么在编码器那边再开一个决策点；
  - 方向：要么由适配策略直接产出 `EncodeParams`，要么让 `Restrictions` 带 `qp_range`，`EncoderSettings` 只做算术。
- **d. CPU 信号两个读者**：
  - `send/deficit.rs:1` 自称“唯一回答……CPU 不够……适配只读它”；
  - 但 `send/mod.rs:106` 把 `encode_us` 也直接交给了 `adaptation.on_frame`（`send/adaptation.rs:36`）；
  - 方向：`adaptation.on_frame` 去掉 `encode_us`，只读 `Deficit`。
- **e. 节奏速率**：
  - `net/mod.rs:141-144` 里，节奏速率 = 回压之后的目标 × 1.0；`cc/mod.rs:35` 是目标 × 1.1（反馈到来之前是 2.5）；
  - 节奏速率跟着回压下降，会让在途量排得更慢，回压更重，这是一个正反馈的风险（推理，WebRTC 的做法见“拿不准”1）；
  - 节奏速率 = 目标 × 1.0 时，关键帧这样的突发只能按编码速率排空，节奏器里会积压，和“延迟第二”冲突；
  - 方向：节奏速率按目标 × 系数，不经过回压；系数只在一处定。
- **f. 目标码率在两处合成**：
  - `estimate.update`（`net/mod.rs:126-132`）之后，又在 `update()` 里被 `pushback.adjust` 改一次（`:141`）；
  - 设计 §4.1 要求“目标码率只在一个函数里合成”。
- **g. 用户码率上限没有任何代码读**：
  - `config.rs:27` 有 `max_bps`；`GoogCc::new(start)`（`net/mod.rs:95`）没有上下限；`restrictions`（`send/adaptation.rs:46-50`）也不读它；
  - 后果：用户选了“省流量”会被静默忽略，违反 `CLAUDE.md`“诚实、不静默降级”；
  - 设计 §7 说它应该进网络层，作为上限。

### F9【中】“目标码率只有网络能写”没有被类型强制

- **位置**：
  - `net/mod.rs:43`：`target()` 返回裸 `Bps`；
  - `send/encoder.rs:73`：`decide(target: Bps, ..)` 接受任意 `Bps`；
  - `send/encoder.rs:98`：测试直接用 `Bps(2_400_000)` 造了一组编码参数。
- **违反的原则**：Type System Discipline；设计 §12.1 不变量 1“唯一写入者：编译期保证”。
- **后果**：任何地方都能绕过网络层造一个目标码率，那条规矩只是名义上的。
- **方向**：
  - 加 `TargetBps`（只能在 `flow::net` 里构造），或者由码率分配产出 `VideoBps`；
  - `decide` 只接受这个类型；
  - 补一个 `compile_fail` 文档测试，证明外面造不出来。

### F10【中】状态没有时限和时间输入，适配策略的接口表达不了自己的规则

- **位置**：
  - `phase.rs:9-19`：`Startup`、`Migrating` 有 `since`，没有 `deadline`；
  - `send/content.rs:22`：`on_change` 不带 `now`，`ContentState` 也没有 `since`；
  - `send/adaptation.rs:40-51`：`restrictions(&self, ..)` 是 `const` 查询，没有 `now`，没有可变状态；
  - `recv/keyframe.rs:11-18`：请求取走以后，关键帧一直不来也不会再请求。
- **违反的原则**：
  - 先定对数据形状；
  - `CLAUDE.md`“每个状态都有出口和时限”；
  - 设计 §5（`ConnectionPhase{Startup{since, deadline}..}`、`ContentState` 各带 `since`）、§9 时限总表。
- **后果**：
  - “一次只动一步、动完有驻留时间”需要记下“上一步在什么时候”，但现在的签名是只读查询、也拿不到时间；
  - 填的时候要连 `SendSide::tick` 的签名一起改，骨架的接口等于还没定下来。
- **方向**：
  - 加 `deadline` 和 `since`；
  - 适配策略拆成“决定一步”（`&mut self, now`，产出一步和原因）和“查当前限制”（`&self`）两个函数；
  - 关键帧请求有超时，超时重发。

### F11【中】`Deficit` 一次只能表达一种不足

- **位置**：`send/deficit.rs:7-20`。
- **违反的原则**：Model the Domain；One decision lives in one place。
- **后果**：
  - 设计 §6.2 写了“网络和 CPU 同时不够时先处理 CPU”，说明两者可以同时成立；
  - 现在的枚举一次只能放一个，“先处理哪个”只能由 `DeficitDetector` 在产出时决定；
  - 这样冲突优先级就从适配策略漏到了不足信号里（设计 §6.1 说不足信号“只回答缺什么、缺多少”），成了第二个决策点。
- **方向**：改成 `Deficit{ network: Option<Shortfall>, cpu: Option<Load> }`，优先级只在适配策略里定。

### F12【中】`tick` 只在“有新画面”时调用，静止后补清晰没有入口

- **位置**：`send/mod.rs:78`；对照 `send/content.rs:6`（`Still`：“不发新帧，补清晰”）、`send/encoder.rs:44`。
- **违反的原则**：先定对数据形状、接口先定（`Z-skeleton.md` §1）；清晰度第一。
- **后果**：
  - 补清晰发生在画面不变的时候，按现在的约定，那时根本不会调 `tick`，`refine_qp` 永远没人产出；
  - 要守住“停下 0.5 秒内变清晰”这道硬门槛，就得改调用约定。
- **方向**：`tick` 按节拍调用，出不出帧由内容状态和适配策略决定（静止时出补清晰帧），而不是由调用方决定。

### F13【中】三条执行路径共用一个可变结构，字段还是公开的

- **位置**：`send/mod.rs:39-57`。
  - `net` 被收反馈的路径（`on_feedback`）和发包路径（`on_sent`）写；
  - `pacer` 被发包路径写；
  - 其余组件被编码路径写（`tick`、`on_encoded`）；
  - `net`、`content`、`fec`、`history`、`pacer` 都是 `pub`。
- **违反的原则**：If a concurrent writer would matter, do not share state；Separate Before Serializing Shared State。
- **后果**：
  - `CLAUDE.md` 记着“编解码挪到独立线程（待做）”。到那时，要么给整个 `SendSide` 加锁，编码会卡住发包和处理反馈；要么只能拆开。
  - 公开字段让调用方可以打乱“每一拍的固定顺序”：测试里 `content.on_change` 是在 `tick` 之后调的（`mod.rs:55-61`），顺序就错了，也没有任何东西拦着。
- **方向**：
  - `tick` 接一份 `NetworkUpdate` 的值快照，不持有 `net`；
  - `net` 和 `pacer` 归网络任务；
  - 编码一侧只持策略组件，内容状态、编码结果的输入走 `SendSide` 的方法，字段私有。

### F14【中】输出没人读，链路没有闭合

- **位置**：
  - `NetworkUpdate.pacing`、`probes`：节奏器没有设速率的接口（`send/pacer.rs`），探测也没人发；
  - `fec.protection_permille()`：没人读；
  - `nack.missing()` 和 `history.resend()` 之间没接上；
  - `keyframe.take()` 没回到发送端；
  - `EncodeParams` 的 `max_pixels`、`refine_qp`、`frame_interval_us`：没有编码器读；
  - `FrameTimes`：链路里没人写；
  - 另外，探测放在查询结果里（`net/mod.rs:145`、`net/probe.rs:16-18`），又没有“取走”或“已发”的接口，以后每次 `update()` 都会给出同一批探测。
- **违反的原则**：
  - `CLAUDE.md`“闭环优先：每个功能都先接进真实链路”；
  - `Z-skeleton.md` §3“不能用的东西不合并”。
- **后果**：骨架说“接口先定”，可这些接口两头只接了一头，填的时候还得再定一次。
- **方向**：
  - 每个输出至少接到一个读者，哪怕读者也是空实现；
  - 探测改成 `take_probes`（`cc/` 就是这么做的），或者带“已发”回执。

### F15【低】入口没解析成合法值，内部打补丁

- **位置**：
  - `config.rs:23`：`fps_cap: Option<u32>`，可以写 `Some(0)`；
  - `send/encoder.rs:65,78`：`.max(1)` 静默改成 1 帧；
  - `config.rs:25`：`fixed_pixels: Option<u64>` 是像素数，表达不了设计 §5 的 `size: Auto|Native|Fixed(w,h)`（宽高比、“原生”都丢了）；
  - `send/mod.rs:61`、`send/adaptation.rs:19`：QP 用 `u8`，可以写 200（H.264 只到 51）；
  - `send/content.rs:22`：千分比用 `u16`，可以写到 65535。
- **违反的原则**：Boundary Discipline、Type System Discipline；`CLAUDE.md`“不静默降级”。
- **方向**：用 `NonZeroU32` 或 `Fps` 枚举、`Qp` 新类型（构造时检查范围）、`Size` 枚举、`Permille` 新类型；内部不再保底。

### F16【低】名字和术语

- `net/mod.rs:74-75`：`update()` 其实是查询，名字却像在改状态（WebRTC 里的 `NetworkControlUpdate` 是名词）。
- `send/adaptation.rs:18-19`：`Restrictions.refine_qp` 是“目标”，不是“限制”，一个结构装了两类东西。
- 同一个 crate 里同名不同义的类型：`Stage`（`trace.rs`）、`SentPacket`、`PacketResult`、`PacketKind`、`ProbeCluster`、`Usage`、`Pacer`；
- 跨 crate 有三个 `flow`：`peerdesk_core::flow`、`peerdesk_e2e::flow`（FlowLog）、`term::flow`。
- 仓库里没有术语表（ub-mode 要求维护一份）。

### F17【低】过程

- 代码提交带了 `[skip ci]`。`CLAUDE.md` 只让纯文档提交跳过 CI，而且要求“本地能跑的（全部测试、覆盖率、端到端）先跑通”。这次只跑了 `flow::` 的 3 个测试和 clippy。
- 偏离 `Z-skeleton.md` 的理由，没有写进动作日志。

---

## 缺什么

1. **`cc/` 的接入**：给 `cc::Gcc` 实现 `NetworkController`，加一个固定码率的对照实现，用开关选，在新量尺上跑 e2e（`Z-gcc-rebuild-plan.md` 第 1 步）。
2. **量尺的第 0 步**：
   - 时间点由链路产生；
   - 加“放行”阶段；
   - 两端的时钟分开；
   - 接进 e2e 报告：清晰度（e2e 已经有 `PixelStage`、SSIM）和各阶段时延两个指标。
3. **设计 §12.1 的不变量测试**：
   - 1：`TargetBps`、`EncodeParams` 在外面构造不了，用 `compile_fail` 文档测试；
   - 2：同一串包，换策略，网络层输出不变。骨架阶段写这条最便宜。
4. **原因**：`NetworkUpdate` 没有 `why`；`Admit::Skip` 不带原因；没有结构化的 `Event`（设计 §2.8、§5）。
5. **设计 §5 类型清单里还没有的**：
   - `Micros`、`TargetBps`；
   - `Allocation{video, audio}`；
   - `ProbePurpose`、`ProbeOutcome`、`LossKind`；
   - `Step`、`Range<T>`、`RefinePlan`；
   - QP 下限（现在只有 `qp_max`，设计是 `qp_range`）；
   - `Phase` 的 `deadline`、`ContentState` 的 `since`。
6. **网络层的输入**：
   - 往返时间（`cc::Gcc::on_report` 需要 `rtt_us`，`flow` 的 `on_feedback` 没有）；
   - 最小、最大码率和用户上限。
7. **SendGate 的“关键帧没确认”状态**，和关键帧请求的超时重发。
8. **迁移路线**：`SendSide` 怎么替换 `media.rs` 的发送端，开关放在哪，什么时候删旧代码。

## 应该删掉或合并的

| 现在的 | 并到 | 理由 |
|---|---|---|
| `net/feedback.rs`、`recv/feedback.rs`、`types.rs` 的 `SentPacket`/`FeedbackItem`/`PacketResult` | `cc/report.rs` | 已有，能表达丢包，有 10 秒的保留期（F5） |
| `net/acked.rs`、`net/alr.rs`、`net/delay.rs`（`Usage`）、`net/loss.rs`、`net/probe.rs`、`types.rs` 的 `ProbeCluster` | `cc/` 的同名模块 | 已有实现和测试，探测带组号（F1、F4） |
| `net/estimate.rs` | `cc::Gcc` 里合成码率的那一处 | 设计要求“目标码率只在一个函数里合成”（F8f） |
| `net/pushback.rs` | `send/drop.rs`（SendGate） | 设计 §4.2：在途上限和回压归 SendGate；也去掉 F8a 的双重反应 |
| `send/pacer.rs` | `crate::pacer::Pacer` | 已有优先级和探测发送 |
| `recv/buffer.rs`、`recv/nack.rs`、`send/fec.rs` | `transport.rs` 的 `Reassembler`、`missing()`、`parity_for`/`rs_parity_for` | 已有 |
| `send/adjuster.rs` | 先删，2b 再加 | 设计 §4.4：偏差校正只给自带码控的编码器（VideoToolbox），不该在所有编码器的路径上 |
| `recv/frames.rs`（`render_at` 原样返回） | 先删 | 设计 §4.5“不缓冲”；“落后时只解最新的”是丢帧，不是定显示时机 |
| `measure.rs:36-58` 的 `slot`/`at` | 一张对照表 | 同一个映射写了两遍 |
| `mod.rs` 大测试里钉常数的断言、`times.total_us` 那条 | 删 | F2；后者和 `measure` 的测试重复 |

要留下的（这些是 `cc/` 里没有的新东西）：
- `NetworkController` 接口、`NetworkUpdate`；
- `send/` 的 `adaptation`、`deficit`、`content`、`encoder`、`drop`；
- `phase.rs`、`config.rs`、`measure.rs`；
- `Bps`、`Bytes`。

---

## 拿不准的（只凭代码和原则判断不了，或者凭的是记忆）

1. **WebRTC 细节（凭记忆，没读原文，`CLAUDE.md` 要求读原文核实）**：
   - `CongestionWindowPushbackController` 只压给编码器的目标，节奏速率按估计 × pacing factor（2.5），不受回压影响；
   - 探测结果在 `GoogCcNetworkController` 里只经过 `DelayBasedBwe` 进 `SendSideBandwidthEstimation`。而 flow 在 `net/mod.rs:121-131` 同时把它直接交给了 `estimate.update`，可能是两处用同一个探测结果。
   - 需要读 `goog_cc_network_control.cc` 核对，再决定 F8e 和这一点要不要升级。
2. **产品负责人有没有口头定过“flow 全新写、不复用 `cc/`”**：仓库文档里只有相反的决定。如果有，F1 降为“缺文档、缺理由”，类型重复和数据形状的问题仍然成立。
3. **TDD 的顺序**：从一个提交看不出测试是不是先写、先失败的。
4. **99% 覆盖率门槛**：没跑 `cargo llvm-cov`。读代码看，flow 的函数基本都被大测试调到了，估计能过，没有验证。
5. **`fixed_pixels` 用像素数**：WebRTC 的 `VideoSourceRestrictions` 也用每帧最大像素数，作为“限制”是合理的；作为“用户固定分辨率”不够。这取决于用户设置最后是不是要宽高。
6. **序号用 u64**：线上格式还没定，序号回绕在哪个边界展开不知道，现在判断不了对错。
7. **`NetworkController` 接口只有一个实现**：`Z-skeleton.md` 提到“固定码率”对照，设计 §4.6 有 AI 整块替换的边界，可能是有意的，不算过早抽象。
8. **crapper、dryer、mutator 没运行**：CRAP、重复、变异存活这几条都是人工推演，变异那条尤其需要实际跑一遍确认。
9. **节奏速率 = 目标 × 1.0 的影响**：现在节奏器不控速，没有实际影响，只在填节奏器时才会暴露。
