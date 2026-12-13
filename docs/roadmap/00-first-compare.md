# 00　逐世界复核首图实验

## 结论

`wire24` 换成 `cold24`，75 场中三秒内首次清晰从 34 场增至 35 场，一秒内仍为 9 场。两组同样的 20 场在约十秒内没有显示画面。**逐项对照有两场退化，原一秒验收失败 66 场，退出码 1。** 两个数字有交集，不能相加。

|世界|wire24 首图 ms|cold24 首图 ms|变化 ms|wire24 总 B|cold24 总 B|变化 B|
|---|---:|---:|---:|---:|---:|---:|
|ms24-01237|1296.267|1322.520|+26.253|331837|335419|+3582|
|ms24-02523|2379.966|2383.079|+3.113|354523|354164|−359|
|ms24-07984|3136.602|2908.138|−228.464|393895|371179|−22716|

其余 52 场可见首图时间相同。两侧有图的 55 场首次显示亮度 PSNR 均为 38.856233742204076 dB，首图即清晰。字节是同一段 9999900 µs 内发送的视频数据报总量，含封装、校验、重传、探测和后续画面。CSV 无法分离首个 IDR 的实际链路开销。

另以 `paced24` 对照 `wire24`。两者三秒通过数都是 34，但 01472 从 2794.246 变成 3094.303 ms，新增超时一次。共 15 场有至少一项退化，含八场首图更慢、八场发送字节更多。汇总通过数会掩盖这样的交换。

## 追加复核 stall24

`8b35031` 沿用同一 CABAC QP 24 编码和首图预算。尚未看到回执跨度拉长时，只有按当前名义节奏、假定后续零丢包也无法在剩余时间内发完未确认字节，才允许 cold24 的额外探测。未确认字节可能包括在途分片。

`wire24` 对 `stall24` 的 75 对记录各有 29 列。排除 `first_flight` 标签，**74 对其余 28 列逐字段相同，只有 ms24-07984 改变 6 列**。两边都只显示 1 帧，首图 PSNR 均为 38.856233742204076 dB。

|原始字段|wire24|stall24|
|---|---:|---:|
|`first_picture_ms`、`sharp_ms`、`capture_to_display_p50_ms`、`capture_to_display_p95_ms`|3136.602|2908.138|
|`sent_datagram_bytes`|393895|371179|
|`sent_datagram_bps`|315119.1511915119|296946.1694616946|

首图提前 228.464 ms，少发 22716 B。按世界分组核对 `events-wire.log` 和 `events-stall.log` 也仅此一场不同，第一次调速由 1595 ms 提前至 995 ms。以回放显示时间验收，逐项退化为 0，三秒通过 34→35，一秒仍是 9/75。其余 66 个一秒失败中含 20 个双侧无图，严格对照退出 1。结论限于本批开发世界。

## 设计

- 范围沿用 [首图预算](00-startup-budget.md) 的 75 个 MMSys 开发世界。同一幅 1440×900 合成桌面、seed 1、30 fps、H.264 Main CABAC QP 24、RTT 180 ms、软件编码耗时模型中值 150 ms。`3decee0` 和 `c0d857c` 的 `desktop_metrics::experiment` 仅改变反馈策略，沿用相同编码。预算和损失分析器因此复用已测首 IDR 214605 B。这个数仅含该画面的码流，CSV 本身无原码流可供重新测量。
- `mmsys_startup_compare.py` 先校验两份完整导出。重用预算工具固定的 manifest、原世界字节、SHA-256、世界哈希、阶段和源参数。两侧分别指定实验组，禁止同侧串组，顺序可不同。重用桌面比较器的字段、时钟、帧率、字节和比特率一致性、分位检查与逐项退化规则。
- 两份表头字段集合须一致。每场均列前后值，`changed_fields` 按原始字段文本列出除实验组名以外的所有变化，含改善。`delta_*` 取后减前。`worse_*` 独立判断时间、画质和成本方向，`regressions` 保留桌面规则检出的具体退化。按导出的十进制数比较，显示时不先取整。首图可见且不晚于期限、首图至少 38 dB、首次清晰等于首图、模糊少于 500 ms、无坏帧才算通过。`lost_*` 表示从通过变为失败，`new_timeout_*` 仅表示原先按时有图、现在超时或无图。三秒用于诊断，一秒约束保留。
- 任一侧无图，图像增量写 NA，仍比较实发成本。任一侧坏帧或无图、候选未过一秒、任一逐项退化，都会保留全部 75 行并退出 1。全部通过才退出 0。缺行、重复、哈希不符、混组、无效数值或有显示却缺清晰时间等证据错误退出 2，不输出部分结果。旧比较器及其拒绝语义不变。

## 复核记录

从 `7002067` 开始。预算和损失支持 `945a074ad03657db5e56d6a22f289a1ee7ed9a8c`，配对工具和测试 `7d0e4675ad81219e3c0c5f1fb828a5a1bb339973`。增补 stall24 与全部字段核查 `b544cd616eef2b559cb22541e3bd2eb9f900b520`。先复现缺组，再用同组日志逐一核对 paced24、cold24 和 stall24 各 75 条起步记录。运行下列 26 项 Python 测试，均通过。另用 wire24 自比，零相对退化，绝对验收仍失败 66 场。

```sh
python3 -I scripts/test_mmsys_startup_budget.py
python3 -I scripts/test_mmsys_startup_loss.py
python3 -I scripts/test_compare_desktop_metrics.py
python3 -I scripts/test_mmsys_startup_compare.py
python3 -I scripts/mmsys_startup_compare.py ../first-wire24.csv ../first-cold24.csv \
  --before-arm wire24 --after-arm cold24 --manifest ../wan/manifest.csv > paired.csv
python3 -I scripts/mmsys_startup_compare.py ../first-wire24.csv ../first-stall24.csv \
  --before-arm wire24 --after-arm stall24 --manifest ../wan/manifest.csv > paired-stall.csv
```

|输入|SHA-256|
|---|---|
|first-wire24.csv|`d8efec061579eae561edf9936cf3561170dd2b3dfcca4136de1d425c4c2865e7`|
|first-cold24.csv|`82df8e8e3c9b61457876caa42b9d337911839351967496fb7d2ff739226ac78c`|
|first-paced24.csv|`af734f0e484df1c39bcc7b0f4156e63c4772bd412249be0a7301119512e656ed`|
|first-stall24.csv|`4d07627e1f6f27aeac20af611d24bffd5e33773ae4e73cee8a11d2c370f4e59f`|
|events-stall.log|`bbfb17585d2958f69d8904cb3e1bb775dfc063b69fdbedc0dd0daab01ee35877`|
