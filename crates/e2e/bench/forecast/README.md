# 发送预测与短尾派发对照

`slow-encode.world` 是合成的 3.5 Mbps 滚动压力场景。使用 QSV 耗时模型并将中位数设置到 45 ms。该设定刻意制造编码压力，不代表 Windows 真机速度。世界文件、真实 H.264 编码器、起始条件和随机种子在两次运行中保持一致。

从仓库根目录运行，确保输出文件名未被占用。对照时两次须启用完全相同的业务特性，只改变 `h264-forecast-tail`。

```sh
world=crates/e2e/bench/forecast/slow-encode.world
features=h264-link-service,h264-batch-confidence,h264-stationary-band,h264-recovery-preview,h264-scroll-strip
cargo run -p peerdesk-e2e --features "$features" --example desktop_metrics -- --temporal --frames before.csv "$world" > before-phases.csv
cargo run -p peerdesk-e2e --features "$features,h264-forecast-tail" --example desktop_metrics -- --temporal --frames after.csv "$world" > after-phases.csv
```

`forecast_eligible` 表示预测超时且通过帧级检查的数量。只有真正提前取出尾包才增加 `forecast_tails`。实发仍须满足同一帧连续原片、没有探测或限速、尾包较短、派发后最多欠一个包且不超过 2 ms 的额度。后续派发仍需偿还。

逐帧比较 source 与 shown 记录以及亮度 PSNR，检查源变化覆盖、显示间隔、冻结、总字节数和延迟分布。派发提前未必改变实显。仿真时间不包含手指或按键输入到首帧变化，也没有真实屏幕扫描时间。预测使用发送端已知的回报，不将确认时间当作显示时间。
