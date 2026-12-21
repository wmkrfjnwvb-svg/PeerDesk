# 低分辨率关键帧的切换成本

试用版 [fb6fb2e](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/fb6fb2ed7460e2b37d2f092fc789a84661cd2f36) 与试验 [d71f3c9](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/d71f3c9594abd48daa184d97595d79401165e4cf) 使用相同的 24 项清单，各保留首轮和复跑。后者在现有变化帧仍然可负担时，以预估切换关键帧的代价决定是否暂缓降至半尺寸。

|观测量|试用版首轮|试验首轮|试用版复跑|试验复跑|
|---|---:|---:|---:|---:|
|广域网预算内可见 / 8,640|5,959|5,530|5,954|5,723|
|广域网最终可见 / 8,640|6,543|6,526|6,664|6,503|
|4G 直连预算内可见 / 1,440|723|619|714|642|
|4G 直连可见延迟 P95，ms|208.3|292.7|414.6|185.4|
|4G 直连新图间隔 P99，ms|250|300|283|717|

试用版和试验的两轮结果均为 6/24 通过，仅局域网通过。微软、4G、5G 均 0/6。复跑中 4G 直连可见延迟分位数变短，但可见总数从 821 降至 684，按时可见数也下降。现有结果不支持合入。几个未发生该切换的场景也有运行差异，无法把所有差值归因于策略本身。16 个显示相位共享网络和画面。

[首轮对照](switch-cost-trials.tsv) · [复跑对照](switch-repeat-pair.tsv) · [输入](switch-cost-inputs.tsv) · [探测](switch-cost-probes.tsv)

校验并解压本目录的 switchcost-logs 和 switchcost-repeat-logs。将后者的 switchcost-24 置于 switchcost-repeat/ 下。按 PREVIEW.md 还原 first24、preview-24 和 preview-repeat/preview-24，复制本目录的 Python 脚本及 baseline-index.tsv 到同一工作目录，运行 python3 -IB switch_cost.py 即可复算。试验与复跑均未增加冻结基准计数。
