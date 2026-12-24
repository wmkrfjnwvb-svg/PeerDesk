# 复用既有带宽探测填充的首屏文字实验

本实验默认关闭。它只在 `peerdesk-e2e` 的 H.264 像素仿真中工作，需要 `--temporal` 和模拟异步编码耗时的输入。未接入客户端、被控端或正式传输协议。

## 对照方法

在仓库根目录运行下列命令，令 `WORLD` 指向相同的办公场景文件。输出包括逐次显示结果和每阶段汇总。

```bash
features=h264-link-service,h264-batch-confidence,h264-stationary-band
cargo run --release --locked -p peerdesk-e2e --features "$features" \
  --example desktop_metrics -- --temporal --frames before.csv "$WORLD" >before-phases.csv
cargo run --release --locked -p peerdesk-e2e --features "$features,h264-probe-text" \
  --example desktop_metrics -- --temporal --frames after.csv "$WORLD" >after-phases.csv
cargo test --release --locked -p peerdesk-e2e --lib --features "$features,h264-probe-text" probe_text
```

对齐每次显示的时间、画面版本和对应亮度 PSNR。单独检查首次显示当前画面且达到 38 dB 的时间、屏幕变化到显示的延迟、冻结和清晰后再次低于 36 dB 的次数。确认发送字节、采集机会、反馈和到达时间没有变化。画面更早看清和操作更快响应是两个独立指标。

## 实验假设和边界

- 仅读取第一次采集的原始像素。独立准备时间假设为 66,667 微秒，不计与其他任务争用 CPU、内存和渲染的时间。屏幕变化后停止发送。不为补清新增、挪动、重传或延迟任何数据报。
- 每场最多使用一个最小突发量，目前为四个已排定的探测包。保留每个探测包体前 12 字节，只有其余部分全为零时才填入标记和完整小块。每块最多 1,100 字节，独立描述来源、尺寸、坐标和重建数据。彩色文字、复杂图片或没有合适探测包的场景可能完全没有收益。
- 仅在解码能证明同源、相邻未变或平移的区域上保留已还原像素。新露出、被遮挡或来源无法确认的区域回到普通视频。只在已有显示时刻合成显示副本，保持 H.264 参考和时域滤波的历史不变。解码排队的其他显示路径不在本次测试范围内。
- 不将探测反馈视为媒体送达，不改变缺片请求、补发或拥塞控制。若评估产品接入，另需双端协商、资源限制、包体校验、真实异步耗时和前后台争用测量。
