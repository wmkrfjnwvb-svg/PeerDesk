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

## 后续实验

下列功能各自默认关闭。只在仿真里两端同时选用，未改变正式客户端和服务器的协商或默认媒体协议。

- `h264-idle-text` 同时启用上述文字实验。首批仍限四包。如果屏幕没变，继续在已有的下一组静止探测中填入至多四包。首批已经使用静止组时不追加。发送端检查组号、序号及数量。保留探测头，不主动申请探测，不因填入文字延长静止时间。首批后仍需保留未送出的候选块，直到画面变化、额度耗尽或会话结束。额外组只有第一个实际填充的包沿用 PTS1 立即补清。其余包标为 PTI1，接收端先存放，在首次有可靠的位移或局部变化证明时按有效区域裁剪后再参与合成。未获得证明的额外像素不显示，乱序不改变包的用途。
- `h264-startup-text` 包含静止补清实验。在首批四包后仅再利用同一启动探测组内最多两个空白包。复制候选块时不消耗静止组的队列，丢失时仍有原来的补清机会。第一次内容变化后停止。不能将 37.978 dB 四舍五入为已达 38 dB。
- `h264-recovery-preview` 供开启 `--temporal` 的同步 H.264、RS 模型使用。独立编译此功能也可验证。前一张多分片静止补清帧和随后两张各带一原片、一校验片的连续操作帧符合布局时，后两张的校验片各携带前一张独立校验行的一半。在可用的四份后继数据都到齐且旧帧恰好只缺一行时，只有后继包到达且没有更新的完整帧等待同一参考，接收端才尝试提前解码三帧，只提交最后一帧。晚到的背景重传不触发提前显示。普通重组器按物理收包结算，仍可能补发已经提前显示的帧。

### 复测

把 `WORLD` 设为输入路径。输出文件各自包含仿真的完整时间线。

```bash
features=h264-link-service,h264-batch-confidence,h264-stationary-band,h264-probe-text
for arm in base idle repair both
do
    case "$arm" in
        base) flags="$features" ;;
        idle) flags="$features,h264-idle-text" ;;
        repair) flags="$features,h264-recovery-preview" ;;
        both) flags="$features,h264-startup-text,h264-recovery-preview" ;;
    esac
    cargo run --release --locked -p peerdesk-e2e --features "$flags" \
      --example desktop_metrics -- --temporal --frames "$arm.csv" "$WORLD" >"$arm-phases.csv"
done
cargo test --release --locked -p peerdesk-core -p peerdesk-e2e --lib \
  --features "$features,h264-startup-text,h264-recovery-preview"
```

除保持旧显示的时间、来源与亮度信噪比外，逐个源变化计算第一次显示该版或更新版本的等待。新增中间画面不能取代原来更晚的清晰画面。保留清晰后跨内容回落和冻结统计。用 trace 的 `--departures` 核对发送、反馈、到达和采集机会，尤其是补清帧第零校验行与操作原片同时丢失的情况。

### 实验包格式与限制

仅在双方显式启用实验时，后继单片帧的保护包使用附加标记 0x40。原有六字节 RS 前缀中，两个字节存放旧帧的原片数与校验行数，两个字节存放大端尾长，最后两字节是半行位置与版本 2。此版本在原有 RS 矩阵之外使用行坐标 255，保留原片和既有校验的系数。若原片和校验共用满 256 个坐标，则退回原有第零行，仅该行缺失时可用。当前帧只有一片，长度由包体确定。数据区前 581 字节与旧帧的一段校验行异或。收端按单片帧正常重组。如果只收到保护包，待先前参考可用再还原原始码流。到期后无法还原的符号不得进入视频解码器。提前显示不触发传输确认，不重复解码。只在有效原参考到达且验证内容相同时完成正常结算。

该格式不能发给未协商的旧接收端。实机使用前还需评估编解码、额外内存及带认证的协商，测试设备切换、异步解码和长时间乱序。仿真时间不包含这些实际 CPU 与渲染代价。
