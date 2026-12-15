# PeerDesk H.264 网络控制职责与故障归属

**评审稿 · 基于 9f74c38 · 只讨论 H.264 和网络。** 本轮先确定写权限、数据流、诊断和验收。下表是迁移目标。现有发送端尚未按它拆完。本轮不改产品算法、协议、阈值或冻结基准。

**落地进度**　[反馈、对账、补片准入与参考恢复](00-h264-feedback-chain.md)已拆出部分代码，原策略的 144 场全量基线单列。[种子 8 的静止前景实验](00-h264-stationary-band.md)只让源端证明像素，接收端决定实显，不改变网络判定。下文保留评审时的代码位置与目标权限。

## 先决定一条事实归谁

接收端发现缺片，发送端决定这片是否值得重传。路径是否承压交给链路判断。编码、纠错、重传和探测共享的字节只能由预算分配器分一次。哪一包先走由发送仲裁决定。是否到发送时刻由节奏器决定。交网成功只能由传输层记录。发送端看不到屏幕时，任何模块都无权宣布画面已经显示。

一个模块可以提出需求，不能替别的模块写结论。所有反馈都经过事件入口。状态改变只发生在该状态所有者处理事件时。读快照、打印日志、查询指标、离线重放均不得改变在线决策。

**代码按六组组织。** 接收与反馈负责从收包到报告，发送端对账负责包、帧和参考，网络控制负责估计、链路判断和总量，媒体控制负责源、帧率、尺寸和编码，资源分配与发送负责各项请求、预算、调度和实际交网，离线验收只读观测。下文 27 项分别限定每个决定的写入者。可以在同一个 Rust 模块中用私有类型和纯函数实现多项职责，无需增加 27 个线程或服务。

排查时从出错结果反查表中唯一发布者。先核对它收到的输入和版本。输入已经错了就继续向上游查，输入正确且输出首次违反规则才在这里改。缺少观测先补记录，所有权变更要先更新权限表和反例测试。

### 为什么要先固定边界

[ms-05719 的交叉复验](00-p03-05719-cross.md)保留了全部 44 项退步。只改变尾片选择会同时改变端点的发送、编码和参考状态，以及后续链路随机抽签位置。固定切窗后的同一时刻，只交换链路抽签位置，再和两套原始运行逐项对照。有 14 项只在两者同时出现时退步。另有 14 项在两种单独交换下都退步。只看最后一次超时，找不到第一个偏差。

种子 5 在 23.620 秒的第 542 份反馈丢失，可直接解释随后两帧超时。保留尾片算法、换回原随机位置后，这次超时消失，但更晚又发生两次。补一份确认只能验证其中一条路径，不能解释整条线路。当前不据此新增规则。

## 一、先看方向，再看权限

```mermaid
flowchart LR
    subgraph RX[接收端]
      R[收包与乱序记录] --> A[组帧和纠错]
      A --> D[解码] --> V[实显]
      R --> Q[反馈调度]
      A --> Q
      D --> Q
      V --> Q
    end
    subgraph TX[发送端]
      I[反馈校验与分流] --> H[包级对账]
      I --> L[帧级在途与结算]
      I --> M[缺片决策]
      H --> E[容量和时延估计] --> S[链路状态] --> C[拥塞控制]
      L --> K[参考链] --> M
      S --> F[纠错需求]
      S --> P[探测需求]
      C --> B[统一字节分配]
      H --> B
      L -->|结算撤销| O[发送仲裁]
      M --> B
      P --> B
      F --> B
      B --> J[帧率 → 分辨率 → 每帧预算]
      J --> G[准入与 H.264 编码]
      K --> G
      G --> U[原片和校验片]
      U --> O
      M --> O
      P --> O
      B --> O
      C -->|节奏上限| T[节奏器]
      O --> T --> W[传输层实际交网]
      W -. 下一事件 .-> H
      W -. 下一事件 .-> L
    end
    W -->|正向数据报| R
    Q -->|反向控制报| I
    V -. 只读 .-> Z[体验验收]
    W -. 只读 .-> Z
```

图中省略时钟、内容供给、协商能力和旧状态。下表是完整的模块边界。每行只拥有自己的状态。发布名是只读结果，代表带版本的值，不代表可写共享对象。没有列出的输入一律不得读取。表格按同一事件内的依赖顺序排列，跨端箭头必须经过传输、收包和校验。

- 每个模块隐含可读本模块的上一版状态和当前事件的单调时间。所有外部输入带 @。先前事实只能读已提交版本。线路状态和历史按会话、方向及路径代次隔离。收端和发端不共享时钟。
- 同轮输入中，状态读取本轮最新已提交版本，未更新时沿用上一版。事件只投递一次，未更新、明确清空和数值为零分开表示。并非每次反馈都触发编码。异步完成使用原任务编号及其预算版本，不重新取当前预算。
- 端点内按顺序运行，不要求每行一个线程。观察端只消费副本。正常链路中没有到模拟器、世界编号、未来丢包或真实带宽的反向依赖。

<!-- ownership:start -->
|模块|端|独占状态与决定|同轮只读|先前事实或外部事件|独占发布|不得做|
|---|---|---|---|---|---|---|
|RxIngress|收|校验数据报，记录实际到达、重复、乱序和接收时间|—|datagram|arrival|凭一次序号跳变判永久丢失|
|Reassembly|收|按帧保存原片、校验片、恢复结果和当前缺口|arrival|report|assembly holes|决定发送端是否补发|
|Decode|收|参考链可解码性、提交及解码完成|assembly|@decoder|decoded|把解码任务入队当作解码完成|
|Present|收|渲染提交及最后真正呈现的源和帧|decoded|@present|shown|推算可用带宽|
|FeedbackOut|收|分别编码到达区间、缺片请求、送达位图及可用阶段，安排反馈|arrival holes assembly decoded shown|@feedback_tick @feedback_io|report|替发送端认定缺片已丢，伪造实显|
|FeedbackIn|发|校验版本、代次、身份、序号窗口，区分旧重复与新证据|—|report @route @caps|receipts gaps arrival_map progress path_sample stages|更新码率、在途或编码器|
|Source|发|记录源代次、输入变化、静止起点、内容需求和设备限制|—|@source @caps|demand limits|猜测网络容量|
|PacketLedger|发|按实际包号登记交网尝试，把到达报告去重并与尝试匹配|arrival_map|sent|attempts packet_samples|把未报告包算成丢包或改节奏|
|Flight|发|发布、有效进度、确认、明确作废和到期未确认，逐帧结算一次|receipts progress gaps attempts|published sent @expiry @route|flight settlement|直接要求关键帧或改变容量|
|Reference|发|维护可用参考、不可用参考、未知参考及恢复意图|settlement stages flight|published|reference|把确认超时写成解码失败|
|Estimator|发|形成容量估计、下界、样本年龄、排队趋势与不确定性|packet_samples path_sample|job queue supply @rtt @route @control_tick|estimate|接纳缺片请求作容量测量或写编码预算|
|LinkState|发|区分证据不足、拥塞、损耗、反馈停滞和恢复|estimate|@route @control_tick|condition|改速率或直接安排探测包|
|RateControl|发|按网络证据与产品约束决定总目标、拥塞窗口和节奏上限|estimate condition limits|@control_tick|target window pace_limit|改变分辨率、补片顺序或 QP|
|Repair|发|据缺口、有效在途和原片、补片交网记录形成有期限的请求|gaps progress attempts flight reference|published queue @rtt @retry|repair_intent|写带宽、记已发、直接插队|
|Protection|发|按损耗及编码结构提出 FEC 需求|condition estimate reference|—|fec_intent|额外扩大总额度|
|Probe|发|决定探测资格、目标与撤销，跟踪探测组|condition estimate reference demand|sent @control_tick|probe_intent|自己投放探测包或写容量|
|Allocator|发|按统一字节口径扣除已承诺量，分配媒体、纠错、补发、探测和发送额度|target window pace_limit repair_intent fec_intent probe_intent attempts|queue sent job encoded|media_rate fec_credit repair_credit probe_credit send_credit|判丢包、决定发送队列顺序|
|FrameRate|发|按输入、处理供给和媒体额度决定采集与编码间隔|media_rate demand limits stages|supply|interval|改码率或自行缩放|
|Resolution|发|按可用媒体额度、帧间隔、参考和内容决定编码尺寸|media_rate interval reference demand limits stages|supply|dimensions|触发网络探测或发包|
|FrameBudget|发|把媒体份额换算成当前帧的有效字节与编码器上限|media_rate interval dimensions|—|frame_budget|再次扣除已分配的 FEC|
|Admission|发|决定本次等待、跳过、恢复参考或开编，冻结任务参数|reference flight demand frame_budget dimensions interval fec_credit stages|queue @capture|job|篡改额度或凭空确认参考|
|Encoder|发|执行 H.264 任务并报告实际耗时、字节、帧类型和是否需细化|job|@encoded|encoded supply|调整网络上限或直接重传|
|Packetizer|发|绑定帧和参考编号，按工作单生成原片及校验片|encoded|—|published fragments|从发布推定已经交网|
|Arbiter|发|在额度内选择保留、撤销、延后和排序，登记每笔预留|fragments repair_intent probe_intent repair_credit probe_credit send_credit reference settlement attempts|queue sent|order|借用未知未来带宽或改变内容目标|
|Pacer|发|唯一维护待发队列、令牌和实际可出队时刻|order pace_limit|@pacing_tick sent|queue dispatch|自行调整优先级、认定包已到达|
|Transport|发|分配包号，记录交网结果、实际时刻及字节|dispatch|@transport|sent datagram|把成功交网当作对端收到|
|Quality|观|只读关联源、发送、实际到达、解码和实显，逐阶段判定|shown sent arrival decoded settlement|@truth|quality|把离线真值或评分写回在线模块|
<!-- ownership:end -->

**边界说明。** 表内 datagram 和 report 均代表经链路实际收到的外部事件，不是另一端刚准备好的对象。反向传输完成通过 @feedback_io 回到 FeedbackOut，独立记录交网失败、反向字节和时间。没有交网记录就不能称为已发。发送队列有且只有 Pacer 一份。Arbiter 持有的是额度预留和顺序决定。PacketLedger 持有的是已交网尝试。Flight 持有的是帧级结论。三个编号空间不能互相代替。

必须绑定原工作单的预算。比如编帧期间出现降速，只影响新决策和当前可发额度。已开编的任务不能回头换预算。Packetizer 使用该任务原先预留的校验额度。编码超支必须显式记录，待发欠账交给下一次分配结算。任何模块不得偷偷把差值转入下一帧、重传或探测。

## 二、丢包由谁判断

同一帧可以同时有原片未到、校验恢复成功、像素已显示、肯定回执未到发送端四个事实。把它们压成一个 lost 标志，就会同时误导补片、网络估计和参考恢复。

|发生的事|仅谁可以作结论|能得到的事实|允许的下一步|
|---|---|---|---|
|原片生成、排队或被撤销|Packetizer、Pacer 各自归档|未发生实际交网|不得计为网络丢包或启动重传等待|
|数据报交网成功|Transport|一次尝试有包号、方向、大小和本地交网时间|PacketLedger 开始对账，原片和补片分开登记|
|收端先见到更大包号|RxIngress|乱序窗口内有一个序号缺口|记录区间，等待补报，禁止认定某个编码帧失败|
|帧缺片|Reassembly|已有的片、校验恢复数、当前仍缺的片|FeedbackOut 合并缺片请求，区分整帧未见和部分已见|
|发端收到请求|Repair|这个请求指向哪个原片，是否已发、有无在途补片、参考是否仍有用|可提出重传意图。请求无权直接进队或降速|
|正向交付报告覆盖已发包|PacketLedger|已到、明确报告未到、尚无覆盖、记录已过期|只有有效覆盖样本交给 Estimator。迟到、重复不得二次计费|
|回执序号跳变或长时间没反馈|FeedbackIn 和 LinkState|反向证据缺口或反馈陈旧|不能反推正向某包已丢，不能构造零吞吐样本|
|送达位图能覆盖这帧|Flight|肯定送达或明确作废，取决于协议语义|只结算范围内帧。窗口之外无证据保持未知|
|在途等待到期|Flight|到期仍未确认|交 Reference 判断现有依赖能否继续，禁止伪造接收失败|
|解码失败或实显完成|Decode 或 Present|真实阶段结果和帧号|可用时通过已协商阶段报告传递，未协商留空|

**计入损耗的规则。** PacketLedger 只跟踪已成功交网的尝试。首次看到缺口先记待定。只有协议能表达缺失、报告窗口确实覆盖该包、乱序等待已结束且仍没有到达证据，才发布该区间的缺失样本。超出范围、证据过期或反馈中断一律记未知。后续迟到以原尝试编号修订样本，Estimator 只应用差额。若旧协议只给总数，保留区间级估计及不确定性，禁止捏造单包结论。重传能否赶上显示期限由 Repair 独立判断，无需等待统计窗口结束。

**重传顺序是确定的。** 先校验会话、代次和身份，再检查已结算或撤销、原片是否交网、已有补片是否排队、上次尝试的可重试时刻、证据是否充分以及内容是否仍有价值。输出候选和原因。额度不足由分配和仲裁记录。实际出队前再查一次是否刚被确认。每个请求都要有最终去向，包括未检查的截断区间。

**身份分开维护。** 同一原片由会话、路径代次、帧号和片号标记。一次传输由方向、通道、扩展序号标记。重传创建新尝试，保留原片身份。反馈序号只在反向通道解释。跨路径时，旧路径迟报若仍能匹配帧身份，可供帧级结算，不能更新新路径容量。历史缺失、回绕歧义和超出位图覆盖范围都显式标记未知。

## 三、弱网在哪里判断，谁执行策略

**唯一判断者是 LinkState。** 它只能使用带时刻、来源和置信度的 estimate。Estimator 根据逐包对账、时延、应用供给和采样条件输出证据。它不读取屏幕内容、不知道世界配置。LinkState 分别给出证据是否新鲜、传输是否受限、是否有拥塞压力、是否存在持续损耗。损耗与拥塞可同时成立。任何单一丢包率都不能证明 Wi-Fi、拥塞或实际容量。

|证据及限制|LinkState 可发布的结论|后续责任|
|---|---|---|
|起步、换路、有效样本不足|未知，附缺少的证据|RateControl 使用显式启动预算，Probe 申请测量，禁止把未知写成带宽为零|
|有发送供给，多个独立有效区间在排队且交付跟不上|拥塞压力|RateControl 收紧目标和在途窗口，Allocator 在总额度内重分配，禁止额外叠加保护流量|
|损耗上升，但队列未持续增长，独立交付仍稳定|有损耗，拥塞未证实|Protection 申请纠错，Repair 仅处理仍有用的缺口。两者都受统一额度约束|
|有效容量下界降低但发送本身更慢，或长时间静止|供给受限或证据不足|不把小帧、跳帧、静止当成容量下降。Source 决定何时有新需求|
|反馈超龄或反向回报中断|估计陈旧，前向情况未知|停止通过旧样本上调。Flight 独立推进期限。Probe 只能申请已授权的探测|
|队列回落且新负载下取得独立交付证据|恢复候选|RateControl 根据新证据放开目标，FrameRate 与 Resolution 在新预算内各自决定恢复|
|链路稳定、编码或解码耗时高|只发布线路结论，处理能力由媒体侧判断|FrameRate、Resolution 读取本地供给，Admission 可结合有凭据的远端阶段耗时，不能反写网络估计|

判定顺序固定为路径代次与样本有效性、证据新鲜度、是否有足够供给、排队与持续交付、损耗、恢复条件。没有证据的维度写未知。拥塞与损耗同时成立时，先由 RateControl 给出总上限，再分配保护额度。新鲜度不足不能宣告恢复。发送端看不到远端处理耗时时不允许猜测。

这里只冻结所有权、证据条件和冲突顺序。具体窗口、阈值、迟滞与升降速度按模块版本管理，迁移初期原样保留现值。任何改变单独实验。禁止把表里的目标规则悄悄混入等价重构。

## 四、一个事件怎样走完

1. **事件入口。** 每端一条本地顺序。事件带 session、route_epoch、方向、单调时间、递增事件号和原因事件号。相同时刻按已记录的事件号重放。保留旧版实测次序，改变同刻优先级要独立验收。定时到期有独立事件，不能靠收到坏包推进时钟。
2. **解析后再提交。** 主反馈先完成格式和会话校验。无效主反馈只产生拒绝记录，不能改时钟、估计或在途。独立扩展无效不抹掉合法主反馈。到达区间、位图、缺片请求和显示阶段分别去重，重复 NACK 可能是下一次合法重试。
3. **同份回报先对账。** PacketLedger 结算尝试，Flight 记录实际进度和帧级结论。新证据先发布，随后 Reference 评估参考链，Estimator 和 LinkState 判断链路。不得用上一轮待确认状态提前起探。同一报告重放不得重复扣字节或消费探测机会。
4. **只通过结果协调。** 每个模块用自己的旧状态和授权输入产生新状态与结果。模块内部禁止直接调用另一个模块的写接口。协调器只负责顺序、投递和版本校验，不拥有“必要时再发一帧”的策略。无输入、过期和冲突都有具名结果与原因。
5. **预算和出队分离。** 目标为 bit/s，分配为指定时间窗内的字节，帧预算为净载荷字节。按同一协议层计原片、校验、重传、探测及各自开销。正反向分别记账。承诺额度只能预留一次，发送时由预留转实付，撤销则释放。编码误差记债，不能靠再乘一次折扣掩盖。入队时刻不能替代交网时刻。
6. **确定性提交。** 记录输入快照版本、判定依据、结果、旧新状态摘要及拒绝原因。上一事件的出队、传输和解码回报须走下一事件。每个带随机性的模块有独立、可复验的抽样输入。读取指标和打开 trace 不得消耗随机数。
7. **离线验收。** 先比较同一模块同一输入得到的状态和结果，再找整场第一个不同事件，最后比较用户的等待、画质和成本。中间的策略成功不能覆盖末端退步。

### 一个字节和一帧只算一次

对一份已确认的发送预算，记录期初可用、新增额度、预留、交网实付、撤销、期末余额和欠账。核对同一时间窗的守恒关系。编码器只能消费媒体子额度，不能把额外校验片、补片或探测算成新的带宽。若确认在补片排队后到达，Flight 只发布结算，Arbiter 发布撤销，Pacer 释放对应队列项，再由 Allocator 核销。任何一方都不能代替另一方写成功状态。

并发时以端点事件号定先后。若肯定送达先于出队，Arbiter 必须在该轮发布撤销，Pacer 不得再派发。若已派发，尚无交网结果，保留这笔预留等传输回调，禁止同时退款和扣费。若交网成功后才获得确认，该次字节仍计实际成本。发送失败回收预留，不计网络丢包。重复回调不可二次结算。

一次收到多个可解码帧时，逐帧记录组齐和解码，呈现回调只确认实际呈现的帧。质量端按采集源代次判断哪次输入得到响应。同源细化不能替更新的输入结束等待。

## 五、出了问题，沿第一处错误查

|现象|先核对的事实|第一责任模块|转交条件|
|---|---|---|---|
|明明已收到还在补|请求生成时缺什么、处理时知道什么、到达报告是否覆盖|Reassembly 和 FeedbackOut|请求当时合理则查 PacketLedger 和 Repair。已撤销仍发才查 Arbiter、Pacer|
|画面已显示却发关键帧|阶段凭据、最后肯定回报的生成、交网、抵达和覆盖|FeedbackOut、FeedbackIn、Flight 依序核实|回报未到先查反馈活性。到达未结算查 Flight。已结算仍恢复查 Reference|
|8 Mbps 码率骤降|原片跨度、抖动、在途旧负载、独立实测和样本年龄|Estimator|证据正确但判断错查 LinkState。判断正确但目标错查 RateControl。目标不变预算变小查 Allocator、FrameBudget|
|同带宽高刷新率更糊|目标、时间窗额度、实际间隔、帧预算、编码字节和处理耗时|Allocator、FrameRate、FrameBudget|开编参数正确再查 Encoder，不能先改容量下限|
|清晰后回落或过迟细化|源代次、参考、编码尺寸、实际解码和实显的帧号|Source、Reference、Resolution、Present 按首差查|旧图覆盖新图查 Present。编码输入已降档查上游预算，禁止靠客户端隐藏低质帧通过|
|改了切窗却在十秒后丢包|第一个不同的发送决定、两端控制状态、网络抽签位置|先查离线仿真和决策记录|同输入策略不一致先修确定性。同策略不同物理事件做交叉试验，不能直接归因于最后一包|

每个问题交回六项证据。复现输入和版本、首次偏差事件、责任模块及它当时能看到的事实、违反的规则、最小回放测试、完整对照结果。不能确定归属时先补观测。不能由发现问题的模块替责任模块执行恢复。

### 用种子 5 的第 385 帧走一遍

接收端在 23,616.217 ms 已显示，Present 记录这一次呈现。23,620 ms 第 542 份反馈交网后在反向链路丢失。只有离线仿真可以直接知道该包丢失。发送端没有这次 FeedbackIn 事件。24,066.426 ms 发送端看到的是等待到期。Flight 可以释放到期占用并记录“未确认”，不能把第 385 帧写成“接收失败”。Reference 只能用它当时已有的参考证据判断是否还有可用依赖。它若要求恢复，要给出失效或不可继续依赖的理由，随后仍走正常准入、额度和发送次序。

回放时分别注入未收到、有效回报先到、有效回报迟到、重复回报四种输入。检查首个不符合这条时序的输出。晚到凭据可补记事实，不能把此前已付的字节退回，也不能复活已撤销的任务。再用种子 12 真缺片验证没有压掉必要恢复。若所有模块都遵守契约而体验仍差，回到产生该决策的策略与验收标准，禁止先给下游添加例外。

## 六、与现有代码的差距

以下位置基于 9f74c38。先把代码移到该负责的地方，保留现有常量、取整方式、调用次序与线上格式。需要改变行为的地方单独列实验，不能夹在移动代码的提交里。

|目前的位置|已经有的分工与交叉写入|迁移后|
|---|---|---|
|[收端缺片与进度](../../crates/core/src/transport.rs#L430-L464)、[回报调度](../../crates/core/src/media/reports.rs#L97-L139)|重组列的是当前空位。到达数还可能含校验片。反馈优先级已有独立实现|保留独立重组和报告。尾部是否有右侧到达证据必须单列，不能用已到数冒充最大原片号|
|[发送端反馈入口](../../crates/core/src/media.rs#L2178-L2229)|同一函数先推进时钟，再解包，更新估计、结算、处理进度、改本轮重试间隔和计数|FeedbackIn 只发布已验证事实。协调器顺序投递，校验失败的时钟问题有独立[复现用例](00-p03-05719-cross.md)|
|[逐包对账](../../crates/core/src/cc/report.rs#L261-L301)、[网络观测](../../crates/core/src/media/network.rs#L71-L117)|包历史能解析反馈与去重，网络层还负责估计器、最近缺口和速率判龄|分出 PacketLedger 与 Estimator。每个样本注明原片、补片、校验或探测，未覆盖和已报告缺失分开|
|[观察回报](../../crates/core/src/media.rs#L2326-L2400)|一个函数处理关键帧损耗、起步和空闲探测结果、网络观察、参考确认、画像切换、静止恢复|分别交给 Reference、Probe、Estimator、Flight、LinkState 和 Resolution。这是第一处应拆的多职责入口|
|[延迟与损耗](../../crates/core/src/adaptive.rs#L154-L214)、[容量分类](../../crates/core/src/framecc.rs#L398-L420)|最高包号增量减本期收包数是区间损耗估计。容量分类还要求有效跨度、发送速度等条件|分别发布损耗提示与交付证据。当前两次有损反馈切换画像是旧策略，不能被多个消费者再各自解释成一次拥塞|
|[帧率](../../crates/core/src/governor.rs#L124-L169)、[缩放](../../crates/core/src/scale.rs#L152-L243)、[开编](../../crates/core/src/media.rs#L1747-L1840)|已有独立的处理能力、预算适配和缩放判断，仍由大对象协调|保留现有计算，改为读取同一版本的预算、内容和处理证据。帧率与缩放不得互相改写|
|[补片选择](../../crates/core/src/media/repair.rs#L70-L163)、[队首实验](../../crates/core/src/media/repair.rs#L324-L397)|选择一片时同步写补片登记、重传计数、字节和输出。队首实验能读取整个发送端并改本轮等待|Repair 只给意图、证据和期限。仲裁通过后再预留。实际发出后才写交网记录。实验也只能读取已授权字段|
|[节奏器](../../crates/core/src/pacer.rs#L179-L267)、[仿真发送入口](../../crates/e2e/src/session.rs#L1140-L1156)|调用方把补片放到队首，补片选择隐含了优先级|收回各入口直接插队的权限，只有 Arbiter 给出队列操作。Pacer 只执行|
|[合并解码与异步提交](../../crates/core/src/media.rs#L2679-L2758)|异步路径在提交解码任务时已有送达记录。同步路径可一次释放多帧|保留原协议中的送达含义，另外记录解码成功、显示和失败。历史端没有的阶段不推定为成功|
|[链路时钟](../../crates/e2e/src/session.rs#L657-L680)、[物理仿真](../../crates/core/src/sim.rs#L296-L345)|布局 1 共用随机流，链路参数在源帧开始时应用|冻结回放原样保留。新因果试验将路径时钟从采集时钟分离，正反方向和各类扰动分别记抽样位置|

### 应借鉴的 Chromium 和 WebRTC 结构

Chromium 的 [Blink 连接工厂](https://github.com/chromium/chromium/blob/ddf772e3d8e9580cf9a47ad70a88e98f5c8ef5e8/third_party/blink/renderer/modules/peerconnection/peer_connection_dependency_factory.cc#L960-L963)将依赖交给模块化的 WebRTC 工厂。该版本 [DEPS](https://github.com/chromium/chromium/blob/ddf772e3d8e9580cf9a47ad70a88e98f5c8ef5e8/DEPS#L3308-L3309) 指向 fe1762b9。以下逐项审阅沿用仓库既有的独立 WebRTC 源码版本 3710345，两个版本不视为同一构建。

|参考源码|具体借鉴|PeerDesk 要保留的差异|
|---|---|---|
|[NetworkControllerInterface](https://github.com/webrtc-mirror/webrtc/blob/3710345e71ad3a7c1f4ed4efef152fd4fc24869a/api/transport/network_control.h#L58-L103)、[NetworkControlUpdate](https://github.com/webrtc-mirror/webrtc/blob/3710345e71ad3a7c1f4ed4efef152fd4fc24869a/api/transport/network_types.h#L276-L293)|按发包、反馈、路由、时钟分事件，控制器输出更新对象|显式保留输入源代次、参考依赖、预算版本与静止需求|
|[TransportFeedbackAdapter](https://github.com/webrtc-mirror/webrtc/blob/3710345e71ad3a7c1f4ed4efef152fd4fc24869a/modules/congestion_controller/rtp/transport_feedback_adapter.cc#L98-L202)|分别登记包、实际发送和回报匹配|帧身份、原片、校验与补片尝试分层，不把全部吞吐当成原片有效率|
|[GoogCC 的反馈处理](https://github.com/webrtc-mirror/webrtc/blob/3710345e71ad3a7c1f4ed4efef152fd4fc24869a/modules/congestion_controller/goog_cc/goog_cc_network_control.cc#L409-L526)|已确认速率、探测样本、延迟与损耗有独立证据路径|桌面静止属于正常供给变化。不能套用摄像头连续流假设和固定参数|
|[NackRequester](https://github.com/webrtc-mirror/webrtc/blob/3710345e71ad3a7c1f4ed4efef152fd4fc24869a/modules/video_coding/nack_requester.cc#L153-L276)、[RTPSender](https://github.com/webrtc-mirror/webrtc/blob/3710345e71ad3a7c1f4ed4efef152fd4fc24869a/modules/rtp_rtcp/source/rtp_sender.cc#L278-L358)|收端发现缺口，发端查历史、排队状态和额度|PeerDesk 有整帧缺失、RS 恢复与依赖帧连带释放。收到 NACK 不等于必须立即补|
|[PostUpdates](https://github.com/webrtc-mirror/webrtc/blob/3710345e71ad3a7c1f4ed4efef152fd4fc24869a/call/rtp_transport_controller_send.cc#L882-L898)、[PacingController](https://github.com/webrtc-mirror/webrtc/blob/3710345e71ad3a7c1f4ed4efef152fd4fc24869a/modules/pacing/pacing_controller.cc#L388-L450)|控制更新有明确消费端，发送节奏单独执行|保留大帧瞬时成本、细化债务和关键输入延迟的独立计量|
|[BitrateAllocator](https://github.com/webrtc-mirror/webrtc/blob/3710345e71ad3a7c1f4ed4efef152fd4fc24869a/call/bitrate_allocator.cc#L485-L534)、[VideoStreamEncoder](https://github.com/webrtc-mirror/webrtc/blob/3710345e71ad3a7c1f4ed4efef152fd4fc24869a/video/video_stream_encoder.cc#L2477-L2530)|网络估计变化、额度分配和编码器执行分离|同一桌面流里仍需核算原片、补片、纠错与探测竞争|

## 七、落地顺序和验收

|顺序|一次只交付这一项|需要证明的边界|
|---|---|---|
|0 本次|冻结职责表、交叉复验和禁止项|职责表可校验，全部 44 项保留，主程序不变|
|1 反馈入口|抽出 FeedbackIn，拆开 on_numbered_feedback 与 observe，先录制原次序|合法反馈逐事件等价。非法主反馈不推进媒体时钟的行为修正单独提交|
|2 对账与参考|分开 PacketLedger、Flight、Reference 与真实显示结果|延迟、重复、乱序、校验恢复、回绕、位图之外和已显示未确认都有独立回放|
|3 重传与执行|把 Round.select 拆为只读计划、仲裁提交和交网回调|同输入重复规划无副作用，确认与撤销幂等，每笔预留与实际字节可对账|
|4 网络判断|从现有控制器逐步分离 Estimator、LinkState、RateControl、Probe|同一份包证据可独立替换估计器，先复现旧控制轨迹，之后才调整弱网判断|
|5 预算与画质|合并字节账，分开帧率、尺寸、开编、编码和分片|大帧、细化、切窗、高刷、保护与探测的费用各扣一次。没有无预算发包|
|6 改进算法|只替换一个模块或一条有归属的规则|模块回放、端到端、独立链路对照、冻结和 v1 全部保留。禁止只挑受益种子|

**每一步都先锁住输入和首差。** 先跑单模块确定性测试，再跑 ms-05719 的 12 个种子，再扩到 144 场及既有画质、交互验收。纯重构要求相同输入时决策、交网、显示和指标一致，墙上耗时单列。真实策略变更单独评审，不能用平均改善抵消单项退步。P0.3 的历史冻结门槛不变。

**代码约束。** 模块状态在 Rust 内私有。策略函数只收窄类型的只读输入，返回具名结果。跨模块写入只能由所有者消费事件，禁止传入整个 MediaSender、MediaReceiver 或可变的其他模块。只有明确登记的编排入口能调用各模块提交接口。每条新规则必须写明唯一所有者、证据、失效条件、费用和反例。没有合法证据时返回原因，禁止跨模块临时发包、改阈值或改状态。

```bash
python3 -B scripts/network_contract.py
python3 -B -m unittest discover -s scripts -p 'test_network_contract.py'
python3 -B docs/roadmap/evidence/2026-12-14/05719/ownership/recheck.py
```

[检查器](../../scripts/network_contract.py)核对 27 个模块和 46 个独占输出，检查无授权读写、同轮反向依赖、绕过传输的跨端读取和观察端回流。[反例测试](../../scripts/test_network_contract.py)故意构造越权。检查器只校验设计契约。现有 Rust 尚未全部按表隔离，不能把脚本通过当作重构完成。
