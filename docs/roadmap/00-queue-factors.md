# 00　解码积压、反馈时效与组帧确认

2026-12-12。沿用[微软开发集回放](00-queue-replay.md)和[30 组串行解码压力](00-receiver-loop.md)。六个候选都未通过，保持默认策略。当前只独立采用高帧率身份保存修正。

## 先区分三个时钟

发送端交出第一片、接收端收齐整帧、解码器完成工作是三个事件。前两者之间可能丢包，后两者之间可能积压。跨端只传耗时，时刻只在本机相减。

* **时效**。先提交回归 `ce6a0bd`。输入每帧相隔 8,334 µs，单线程每张需要 20 ms。回报仍每 20 ms 到达时，排队会使“从提交到收到回报”的耗时超过半秒。第 18 份回报时已失去保护。候选 `559da72` 只对已建立的解码瓶颈扣除本次已知排队，保留最初取样、250 ms 失联、时间自洽和格式变更检查。另用 `61ce907` 将时效和等待拆开。
* **等待**。测试 `55396c6` 和实验 `2343020`，尝试在刚证实积压时让解码队列消化同一参考链的后继帧。逐笔计数后发现交出首片并不能证明整帧抵达。
* **确认**。测试 `0bfadd1` 固定已交出 16 帧但只有 4 帧确认的反例。实验 `f5f35de` 只计连续且确认组帧的后继，遇缺口、切换格式或不确定状态就停止。组帧确认仍不能证明最后一定解码显示。

## 复现一次等待放大

世界 `ms24-03761`，哈希 `4e825e69ccd1b2a6`。先在带诊断的旧等待算法上核对 03761、05607、00883 的主表，三行与原实验相同。第 711 ms 收到第 6 帧的反馈，排队 27,324 µs，后继已经交出 34 帧，只确认了 3 帧。旧计算的下次可发时刻为 960,615 µs。只计确认后是 748,288 µs。第 792 ms 开始判丢第 10 帧及多帧后继。

相同 4 秒内，只改这项计数，显示 20 → 100 帧，最久等待 1,078.336 → 740.206 ms。无额外等待的 phase 在这个世界同样显示 100 帧。确认法的采集到显示 P95 由 193.364 增到 613.896 ms，冻结也由 8 次增至 9 次。两次运行显示的帧集合不同，不能只按已显示样本的 P95 选方案。叠加时效变化后仅显示 55 帧，还存在别的影响。

## 配对结果

下表均相对 dev，共 75 个世界。每格为数值下降场数 / 上升场数，未变不列。延迟、冻结、字节、未完成帧越少越好，显示帧和 PSNR 越高越好。四场都没有显示的世界为 00859、02806、04305、04694，保留在 CSV 和正式校验，校验退出 2。下表只诊断 71 个有显示的共同世界。

|方案|延迟 P95|显示帧|冻结|PSNR P10|PSNR P50|最后 PSNR|发送字节|附加反馈字节|未完成帧|
|---|---|---|---|---|---|---|---|---|---|
|phase|43/10|19/8|14/13|10/27|17/39|22/34|32/24|24/25|39/10|
|drain|47/6|28/4|20/23|7/27|12/44|26/30|38/18|28/28|42/8|
|work|50/3|30/4|21/28|4/31|10/46|30/26|48/8|30/26|44/5|
|fresh|49/4|28/7|13/36|4/31|10/45|33/23|47/9|32/20|43/7|
|confirmed|44/9|20/8|13/13|10/27|18/38|21/35|34/22|24/26|37/12|
|both|49/4|28/7|13/36|4/31|10/45|33/23|46/10|32/20|43/7|

30 组压力测试中，六个候选各有 10 组出现退步。以 144 fps、单程 90 ms、解码 20 ms 为例，window 与 work 同样显示 77 帧，未完成帧 144 → 14，P95 为 1,025.890 → 529.762 ms，冻结 3 → 5 次，亮度 PSNR P10 和 P50 都降低。下一步逐个检查每次变化到下一幅含该变化画面的间隔。

## 复验与原始结果

微软 MMSys 2024 BWE Challenge emulated，Khairy 等，arXiv:2403.06324，CC BY 4.0。仅容量和丢包序列从数据集派生，其他参数和所有画面来自仿真。原始出处、选样和许可见[数据说明](00-network.md)，未使用保留集。先按[开发集命令](00-queue-replay.md)生成 rxwan 和 dev 对照。

|名字|提交|peerdesk-core 功能|30 组退步项数|结果|
|---|---|---|---:|---|
|phase|3b862e7|receiver-budget|30|[30 组](rb-phase.csv) · [75 组](rs-phase.csv) · [附表](rs-phase-peers.csv)|
|drain|2343020|receiver-drain|31|[30 组](rb-drain.csv) · [75 组](rs-drain.csv) · [附表](rs-drain-peers.csv)|
|work|559da72|receiver-work|30|[30 组](rb-work.csv) · [75 组](rs-work.csv) · [附表](rs-work-peers.csv)|
|fresh|61ce907|receiver-fresh|32|[30 组](rb-fresh.csv) · [75 组](rs-fresh.csv) · [附表](rs-fresh-peers.csv)|
|confirmed|f5f35de|receiver-confirmed|29|[30 组](rb-confirmed.csv) · [75 组](rs-confirmed.csv) · [附表](rs-confirmed-peers.csv)|
|both|f5f35de|receiver-confirmed 和 receiver-fresh|30|[30 组](rb-both.csv) · [75 组](rs-both.csv) · [附表](rs-both-peers.csv)|

在 `f5f35de` 上可重新切换下面的功能。结果文件应使用新路径。比较脚本取桌面集成分支的 `cf6c7ff`，压力对照用 [window](rb-window.csv)。

```sh
flags=peerdesk-core/receiver-confirmed,peerdesk-core/receiver-fresh
cargo run --release --locked -p peerdesk-e2e --features "$flags" --example receiver_budget > rb-new.csv
cargo run --release --locked -p peerdesk-e2e --features "$flags" --example desktop_metrics -- \
  --receiver-reports rs-new-peers.csv --decoder-events rxwan/*.world > rs-new.csv 2> decisions.log
python3 -IB scripts/compare_receiver_budget.py rb-window.csv rb-new.csv
python3 -IB scripts/compare_desktop_metrics.py rs-dev.csv rs-new.csv --receiver-reports rs-dev-peers.csv rs-new-peers.csv
```
