# WebRTC 办公试用版与首轮基准

[打包运行](https://github.com/wmkrfjnwvb-svg/PeerDesk/actions/runs/50797243475) 使用 `experiment/webrtc-preview-002c4d6` 的 `fb6fb2ed7460e2b37d2f092fc789a84661cd2f36`。它与 `experiment/webrtc-desktop-stability` 的 `002c4d6fee962177dd02db7c865156be6096774c` 代码树相同，树 ID 为 `a22aefd928681d361ebdb42eade203732067af12`。此处记录该提交的 Linux 软件 H.264 仿真。Windows 和 macOS 安装包的实机性能尚未测量。

首个 WebRTC 源码节点为 `27784dd0d9cfb4b6cbd6958d320c15ff5aae4f56`。最早具备本组完整仿真收据的是 `refactor/webrtc-desktop` 的 `8ccd2a3038ee45ce6e55ceb09c90a7dd506deba8`。下文以它为初版。两版锁定同一 WebRTC M159 stable `e4a7ca72d35873b589b3b5cb85bb016c60b2534d`。未使用旧帧协议、v1 或其他试验版代替基准。

## 决策

广域网同一批交互中，试用版让约 69% 的输入按时可见，初版为 19.6%。两轮试用版仍各有约 31% 超时或未识别。**可用于体验和诊断，未达到发布标准。** 4G 和微软的长间隔及微软文字退步都要保留。全量基准进度以 [索引](baseline-index.tsv) 为准，这两轮都不增加基准通过数。

|指标|初版|试用版首轮|原二进制复跑|
|---|---:|---:|---:|
|首批独立场景通过数|0/24|6/24|6/24|
|微软、4G、5G 各自通过数|各 0/6|各 0/6|各 0/6|
|局域网通过数|0/6|6/6|6/6|
|广域网预算内可见 / 8,640|1,690（19.6%）|5,959（69.0%）|5,954（68.9%）|
|广域网最终可见 / 8,640|5,117（59.2%）|6,543（75.7%）|6,664（77.1%）|
|广域网可见输入合并 P95，毫秒|450.0|246.9|249.0|
|广域网 1 秒共同检查点关键数字错误 / 16,896|3,995（23.6%）|4,480（26.5%）|5,120（30.3%）|

预算按各路径初始往返时间加 80 毫秒。按时覆盖率的分母包含未识别输入。P95 只对读到实际像素的样本计算。为避免选择偏差，将两版均能识别的同一输入与同一显示相位取交集。首轮共有 4,559 对，P95 从 415.6 降至 214.6 毫秒。复跑共有 4,594 对，P95 从 426.0 降至 224.0 毫秒。不可把 16 个刷新相位当成 16 次独立网络试验。

## 输入标记模式

下表为首轮，两版均以 30 FPS 为目标。箭头左侧为初版，右侧为试用版。帧率只计运动窗口内能识别的新图，长间隔也可能由像素无法识别造成。发送量取相同的完整运动秒内传输字节，不等于编码器目标码率。

|路径|输入可见 P95 毫秒|新图 FPS|间隔 P99 毫秒|发送 Mbps|试用版预算内可见|
|---|---:|---:|---:|---:|---:|
|局域网直连|17.7 → 17.7|30.0 → 30.0|33 → 33|6.85 → 3.69|2,416/2,416|
|局域网中继|18.8 → 17.7|30.0 → 30.0|33 → 33|6.94 → 3.75|2,416/2,416|
|微软直连|445.8 → 230.2|20.8 → 25.8|133 → 100|0.88 → 1.50|1,198/1,440|
|微软中继|394.8 → 252.1|20.0 → 24.5|183 → 117|1.12 → 1.36|1,056/1,440|
|4G 直连|493.8 → 208.3|9.2 → 17.6|283 → 250|0.34 → 0.33|723/1,440|
|4G 中继|537.5 → 182.3|5.6 → 16.6|217 → 700|0.32 → 0.40|686/1,440|
|5G 直连|287.5 → 201.0|24.0 → 26.5|217 → 133|1.54 → 3.15|1,144/1,440|
|5G 中继|294.8 → 234.4|20.4 → 27.9|117 → 133|1.10 → 1.53|1,152/1,440|

直连预算依次是局域网 80.6、微软 188.1、4G 169.4、5G 151.6 毫秒。复跑 4G 直连 P95 回升到 414.6 毫秒，4G 中继间隔 P99 降到 283 毫秒。同版不同轮次不能择优合并。

## 回放和文字

普通回放不插输入标记。局域网直连保持 30 FPS。4G 直连从 7.24 提升到 26.34，间隔 P99 却从 150 增至 200 毫秒。5G 直连从 25.03 提升到 29.25，间隔 P99 保持 67 毫秒。微软直连从 25.07 降到 23.21，间隔 P99 从 183 增到 367 毫秒。

文字使用规定字库。1 秒检查点可能被下一次切换取消。按各轮所有实际检查点计，广域网关键数字误读依次为 4,763/17,664、5,248/17,664 和 6,656/18,432。按三轮共有的任务、相位和目标场景匹配后，微软为 0 → 1,632 → 2,208 / 6,144，4G 为 3,072 → 2,848 → 2,912 / 4,608，5G 为 923 → 0 → 0 / 6,144。局域网三轮均为 0/10,752。此项无法证明 v1 画质等价。

## 复算

[首轮逐项](preview-pair.tsv) · [复跑逐项](preview-repeat.tsv) · [文字交集](preview-digits.tsv) · [原始试用版](preview-logs/) · [复跑原始数据](preview-repeat-logs/)

四个固定世界分别为 ms-02560/0、ucc4g-car-3/0、5Gophers walking/0 和 office-lan。每个世界均含直连和中继的回放、输入标记、文字。60 Hz 显示以 16 个相位核算。物理编解码耗时单列，未计入虚拟时钟。复算校验任务、世界、输入次序、路由、时间窗口、预算、逐文件摘要和显示收据。像素可见性来自显示槽的动作识别，不按帧号或 SEI 判成功。

从仓库根目录运行以下命令。所有原始数据都在分卷中，无需重新跑基准。

```bash
set -euo pipefail
d=benchmarks/office/webrtc-8ccd2a3
root=$(mktemp -d)
for n in logs preview-logs preview-repeat-logs; do
  python3 -IB scripts/webrtc/archive.py "$d/$n"
  mkdir "$root/$n"
  cat "$d/$n"/logs.tar.zst.part* | tar --zstd -xf - -C "$root/$n"
done
a="$root/logs"
b="$root/preview-logs/preview-24"
c="$root/preview-repeat-logs/preview-24"
python3 -IB "$d/preview_pair.py" "$a" "$b" "$root/pair.tsv"
python3 -IB "$d/preview_pair.py" "$a" "$c" "$root/repeat.tsv"
python3 -IB "$d/preview_digits.py" "$a" "$b" "$c" >"$root/digits.tsv"
for n in pair repeat digits; do cmp "$root/$n.tsv" "$d/preview-$n.tsv"; done
```

## 运行库分开验证

同一提交上，第一次把两个测试集放在同一个启用 `rtc-sim` 的 Cargo 调用中，仿真测试 41 项通过，网络测试 28 项通过、6 项失败。原因是仿真库的 [pdr_create](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/fb6fb2ed7460e2b37d2f092fc789a84661cd2f36/crates/rtc/native/rtc_peer.cc#L793) 禁止在虚拟时钟旁创建真实连接。另起 Cargo 进程使用桌面 SDK 后，34 项网络测试全部通过，包括这 6 项。未改产品或跳过断言。保留[首次调用](test-preview.log.zst)和[桌面复验](test-preview-desktop.log.zst)记录。构建时两套库的 PEERDESK_RTC_DIR 指向同一 SDK 根目录，各自的动态加载路径必须分别指向仿真子目录与桌面目录。

```bash
target=x86_64-unknown-linux-gnu
LD_LIBRARY_PATH="$PEERDESK_RTC_DIR/simulation/$target" cargo test --release --locked -p peerdesk-e2e --features rtc-sim --lib rtc::
LD_LIBRARY_PATH="$PEERDESK_RTC_DIR/$target" cargo test --release --locked -p peerdesk-net --features webrtc --lib rtc::
```
