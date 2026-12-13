# P1.3　高刷帧率由哪一环限制

任务分支 `codex/p13-supply`，从 `codex/h264-lab@603ab5d` 分出。沿用单段软件 H.264、真实 OpenH264 编解码、确定性分片网络。只读记录和离线复算，未改默认产品路径、仿真世界、指标、收发决策或指纹。

**先看直接阻塞，再看调节器。** [原 110 行](../../crates/e2e/bench/motion-c823587.csv)来自 22 次发送，每次离线扫描五档刷新率。18,264 次采集没有一次观察到有效帧率低于设定值。240 fps 同档下，7 ms 服务模型让编码线程忙挡住 475 拍，零耗时时没有一拍因编码忙跳过。4 秒的旧实验短于 CPU 连续过载的最短检查周期，不能据此主张真机不受 CPU 限制。

## 谁能看到什么

|模块|这一侧可用的证据|证据边界|
|---|---|---|
|[被控端采集与开编](../../crates/net/src/host.rs)|实际采集到达、本机时间、内容变化、补帧需求、上一任务是否占用线程|未采到的新图数量不可知。模板标称源帧率、动作步号、未来输入只供复盘。真实静止桌面可能不需要新帧|
|[帧率调节](../../crates/core/src/governor.rs)|配置值、CPU 上限、预算上限、上次已产出帧的开编时刻|两路状态各自保留，生效值取小。降档都从当时的有效档起步，回升各看自己的档。看到两路上限不代表两条独立因果链|
|[编码占用](../../crates/core/src/cpu.rs)|本地任务耗时扣等待、开编间隔、软硬件类型|忙时不会再问发送闸门。一次忙与调节器判定过载分开。软件占用连续两次 ≥85% 才降档，首次查在 100 ms 后，之后间隔至少 5 秒。只在有产出任务完成时更新|
|[媒体层](../../crates/core/src/media.rs)|任务自身预算、完成时的实际载荷和 QP、未确认关键帧、近期在途量、节奏器状态|预算非零、载荷严格超过两倍且 QP ≥37 或未知，连续三帧才触发预算降档。超过一倍预算、关键帧未确认或节奏器忙均不能直接证明瓶颈容量下降|
|[接收端交付与离线显示](../../crates/e2e/examples/motion_metrics/panel.rs)|接收端能数重组、解码和交付。离线再按刷新拍选最后一幅|ACK 不等于显示。收发两端没有共用真机单调时钟。仿真真值、未来到达、理想刷新、采样画质和采集至采样时间不得送回估计器|

[回放](../../crates/e2e/src/session.rs)在原闸门已经返回、尚未开编时读取状态。每次只问一次有副作用的 `frame_gate`。编码器忙时不问。`limits.csv` 随每拍列出 `cpu_fps`、`fit_fps`、`transport_ready`。最后一项只检查当前关键帧、在途和节奏器的合并条件，使用无副作用的查询。仅在独立高刷实验中采集。旧 `captures.csv`、`frames.csv` 和 `samples.csv` 继续使用原接口。旧回放缺分项时填 `NA`，不会依据模型参数补造。

## 怎样复算

[离线脚本](../../scripts/motion_supply.py)按模板哈希、种子、时钟模式、源和目标关联。同一发送不随显示行重复统计。源步长与时间只用于核对同一条采集序列，显示帧号按交付记录独立重算。旧明细没有内嵌身份，必须保留每次汇总和同名目录的对应关系。

1. `sender.csv` 的采集数等于开编加六类首个阻塞。按检查顺序为编码忙、无需求、节拍未到、等关键帧、在途满、节奏器忙。后面三项的最后触发时刻记作 `last_transport_gate_us`，不代表此后一定没有积压。
2. `reduced` 数有效上限低于配置的拍数，`cpu_below` 与 `fit_below` 可重叠。只对实际命中 `cadence` 的拍，按调节器原取整次序复核间隔。上次产生码流的开编时刻距本拍至少要有 ⌊⌊1,000,000 / fps⌋ × 9 / 10⌋ µs。同刻先完成、再采集。
3. 即使使用配置值也未到时刻，计入 `configured`。余下的 `adaptive` 分为仅 CPU 挡住、仅预算挡住、两路各自均足以挡住、传输门仍关、缺证据五项。前两项要求另一路已经到时刻。三种发送阻塞任一成立优先计入 `overlap`。这只解释当前一拍，不允许把多拍相加当成解除上限后能多发的帧数。真改一拍就会改变下一拍的参考链、发布与网络状态。
4. `changes.csv` 记首次观测到新上限的采集时刻，另列上一有输出任务的帧号和完成时刻。末尾完成后若没有再采集，不报告该次换档。`service_us` 累加窗口内有输出且已发布任务的模型服务时长。它不等于 CPU 调节器占用比例，也不读取受环境负载影响的 `wall.csv`。开编数由已发布、末尾有输出但未发布、编码无输出三项组成。
5. `panel.csv` 按首次不早于交付的刷新拍分桶，同拍末幅胜出。交付数 = 更新数 + 同拍被覆盖数 + 末拍之后的图数。刷新拍数 = 首图前空拍 + 更新数 + 重复旧图的拍数。零相位、结束时刻不补拍。理想显示结果不能证明物理显示器刷新能力。

## 旧数据说明了什么

[发送表](../../crates/e2e/bench/motion-supply/previous/sender.csv)和[刷新表](../../crates/e2e/bench/motion-supply/previous/panel.csv)由原实验 `c823587` 的明细复算。原 22 次采集共 11,696 次开编，1,541 次编码忙，4,010 次原配置节拍未到，788 次等待关键帧，64 次在途满，165 次节奏器忙，无静止跳过。11,694 帧已发布，另有 2 次末尾任务未发布。超出单帧预算的有 1,681 帧。11,617 帧组齐并解码，11,582 次交付。窗口末在途不能全算永久丢失。

下表取原 `uniform` 同档零耗时，1280×720，4 秒，链路 300 Mbps。载荷含编解码帧头，与实际开编预算同口径。未计传输包头、纠错、探测、重传，这些按原汇总的发送总字节另验。

|源＝目标 fps|开编|最后一次命中传输阻塞 µs|载荷总 B|任务预算总 B|超预算帧|交付|360 Hz 更新 / 同拍覆盖 / 截尾|
|---:|---:|---:|---:|---:|---:|---:|---:|
|30|116|166,666|6,483,012|7,201,920|7|116|116 / 0 / 0|
|60|230|183,333|6,904,811|7,402,892|39|228|227 / 1 / 0|
|144|542|402,777|6,972,220|7,483,980|240|536|534 / 2 / 0|
|240|899|404,166|5,431,203|7,645,511|13|889|884 / 4 / 1|
|360|1,339|402,777|7,320,139|7,674,331|130|1,327|1,184 / 142 / 1|

- **供给。** 源 30、目标 360 只有 120 次机会，116 次开编，4 次等待关键帧。抬高配置不能凭空产生采集。源 360、目标 240 反而因两档离散时钟不同，1,440 次只有 679 次开编，另有 679 次配置节拍未到。源和目标同为 240 时这项是零。
- **编码与预算。** 同档 240 在 404,166 µs 后没有再次命中传输阻塞。4 秒累计有 7,645,511 B 任务预算，载荷只用约 71%。结合[第 63 帧固定参考的 QP 复放](03-motion-controlled.md)，低码率可在没有自适应降档的情况下出现。仅把编码模型改成 7 ms 后，431 次开编，430 帧发布，合计服务 2,942,373 µs。预算超额 169 次，依然未观察到帧率上限下降。
- **刷新。** 同档 240 零耗时的 889 幅交付在 60 Hz 下只更新 225 幅，660 幅同拍覆盖，4 幅末尾截断。在 360 Hz 下更新 884 幅。相同发送路径无法靠加快理想显示提高已经交付的数量。360 档即使刷新与源同频也会同拍覆盖，不能仅以名义频率判断。

## 延长到 12 秒，先把编码占用和降档分开

实验代码 `6984de4`，离线核对 `2c22e9a`。源和发送目标固定 360 fps，`uniform`，软件 H.264，320×240，每次 4,320 次采集，解码时钟为零。小画幅用于低成本观察两个 5 秒检查窗。14 ms 是[办公编码服务模型](../../crates/e2e/src/encode_time.rs)中位参数，刻意构造压力，不是此分辨率的实机测量。详见[发送](../../crates/e2e/bench/motion-supply/paired/sender.csv)、[换档](../../crates/e2e/bench/motion-supply/paired/changes.csv)、[刷新](../../crates/e2e/bench/motion-supply/paired/panel.csv)与[原汇总](../../crates/e2e/bench/motion-supply/paired/summary.csv)。

|链路 Mbps|模型 ms|开编 / 发布|线程忙|关键帧 / 在途 / 节奏|CPU 降档期间的采集|仅 CPU 节拍拦截|交付 / 360 Hz 更新|
|---:|---:|---:|---:|---:|---:|---:|---:|
|1|0|4058 / 4058|0|73 / 189 / 0|0|0|4039 / 3469|
|1|14|775 / 774|3365|72 / 0 / 0|671|108|772 / 772|
|300|0|4213 / 4213|0|58 / 11 / 38|0|0|4203 / 3876|
|300|14|776 / 776|3372|58 / 0 / 10|637|104|774 / 773|

四次均未观测到预算帧率降低。即使 1 Mbps、零耗时的 224 帧超出单帧预算，实际节拍拦截为零。反过来，14 ms 的两条路径都从 360 降至 60，正是办公档位在 360 以下的最高一档。

**定位第一次变化。** 对 300 Mbps、14 ms 按任务实际开编和发布时刻复算。软件 RGB 路径无硬件等待读回，服务时间取发布减开编。首帧不进占用分子。其后每帧累加服务时间与相邻开编间隔，间隔最多计 1 秒，窗口按实际检查时刻重置。

|检查帧|检查时刻 µs|累计服务 µs|累计开编间隔 µs|占用整百分比|
|---:|---:|---:|---:|---:|
|3|213,542|39,438|188,888|20|
|336|5,228,126|4,571,714|5,025,000|90|
|677|10,228,563|4,534,460|4,994,445|90|

第 677 帧发布后满足连续过载。10,230,555 µs 首次在采集点看到 CPU 60、预算 360，**该拍实际开编**。直到 10,280,555 µs 才出现首个单由 CPU 节拍挡住的机会。降档后的 637 拍分为 434 拍线程忙、104 拍节拍未到、99 拍开编。即使交付低于源帧率，不能先把差值当作网络压低的有效帧率。

## 单独改变链路、发送配置和画幅

仍用 360 fps 源和目标，改为 4 秒、零编码服务时间、1,440 次采集。前四行均为 1280×720，只在两档合成链路和两档发送速率配置上限之间切换。第五行只把第二行的画幅改成 640×360，视频动作时钟一致，源像素随尺寸变化。详见[发送](../../crates/e2e/bench/motion-supply/links/sender.csv)、[换档](../../crates/e2e/bench/motion-supply/links/changes.csv)、[刷新](../../crates/e2e/bench/motion-supply/links/panel.csv)与[原汇总](../../crates/e2e/bench/motion-supply/links/summary.csv)。

|链路 / 发送配置 Mbps|开编|关键帧 / 在途 / 节奏|仅预算节拍阻塞|预算与传输重叠|超单帧预算|交付 / 360 Hz 更新|交付冻结|
|---:|---:|---:|---:|---:|---:|---:|---:|
|1 / 1|122|102 / 40 / 0|367|809|63|120 / 120|0|
|1 / 30|122|102 / 39 / 0|387|790|62|120 / 120|0|
|300 / 1|187|101 / 1152 / 0|0|0|184|187 / 183|1|
|300 / 30|1339|66 / 9 / 26|0|0|130|1327 / 1184|0|
|1 / 30，小画幅|488|80 / 872 / 0|0|0|186|482 / 482|0|

**预算降档正例。** 第二行 `36c5baef6a85c869`。前三帧 QP 分别为 47、51、51。载荷 / 预算为 5,186 / 194 B、14,719 / 537 B、2,619 / 537 B。全部达到触发条件。第 3 帧在 288,888 µs 发布，291,666 µs 首次看到预算允许的帧率从 360 降至 60，CPU 仍是 360。第 6 帧在 430,555 µs 发布，433,333 µs 看到预算档降到 30。发生节拍拦截的 1,177 拍中，790 拍即使已到时刻也无法通过传输门。不能把 1,177 当成预算调节器单独挡掉的帧数，也不能将 790 再加到原门控统计中。

**高容量与低配置的反例。** 第三行 `a3d393fdd1da5f41`。保持发送速率配置 1 Mbps，把链路从 1 提到 300 Mbps，开编 122 → 187。184 帧超过单帧预算，但满足调节器降档条件最多连续两帧。首个未能延续序列的是第 3 帧，载荷 2,681 B、预算 2,114 B、QP 50。此时反馈排队为 826 µs，第一行第 3 帧为 66,025 µs。相同配置不等于相同的实际任务预算。

- 交付帧 1、2 分别在 27,906 和 256,732 µs，中间相隔 228,826 µs。第 2 帧为全尺寸关键帧，66,666 µs 开编且首发，239,955 µs 末发，285,437 µs 收到确认。期间 78 拍命中等待关键帧。该次没有排队丢弃、随机丢包或重传。不能把交付冻结直接记成网络丢包。
- 共发 735,286 B，折算 1.471 Mbps。逐帧媒体包 490,486 B，其中编码载荷 472,758 B，另有校验包 225,600 B，剩余 19,200 B 未计入这两项。控制器配置上限不能代替链路总字节硬限。显示端离线刷新无法解释这些发送开销。

四条 720p 路径中，只有两条实际触发了预算降帧率。第五行即使有 872 次在途满，预算帧率也未动。这组只证明同一类低帧率能由不同环节形成。它不支持统一放松在途窗口、取消预算保护或提高 CPU 阈值。

## 复验

**旧输入。** 在单独的 `c823587` 工作树按[原实验](03-motion-controlled.md#复现)生成明细，每个工作树独立 `CARGO_TARGET_DIR`。令 `previous` 指向含原始 22 个汇总及同名目录的路径。回到本分支运行，避开原文的 `combined.csv`。

```sh
set -eu
export LC_ALL=C
out=$(mktemp -d)
archive=crates/e2e/bench/motion-supply
python3 -I scripts/test_motion_supply.py
python3 -I scripts/motion_supply.py --out "$out/old" \
  "$previous"/exact-*.csv "$previous"/legacy-*.csv "$previous"/uniform-*.csv
for file in sender panel; do
  cmp "$out/old/$file.csv" "$archive/previous/$file.csv"
done
```

**新输入。** Linux x86_64、Rust 1.97.0，单线程低优先级运行。链路、模型和内容时钟均通过原实验入口配置。生成器保留合成网络、办公策略、种子 1、50 ms 往返、0–3 ms 单向附加抖动和发送配置上限 30 Mbps。用新目录，旧对照不覆盖。

```sh
unset PEERDESK_ESTIMATOR
export CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=1 CARGO_TARGET_DIR="$PWD/target"
export CARGO_PROFILE_RELEASE_LTO=false CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16
opt='profile.release.package.peerdesk-e2e.opt-level=3'
nice -n 10 cargo --config "$opt" test --locked --release -p peerdesk-core --lib supply_snapshot
nice -n 10 cargo --config "$opt" test --locked --release -p peerdesk-e2e --lib supply_snapshot
nice -n 10 cargo --config "$opt" build --locked --release -p peerdesk-e2e --example motion_metrics
python3 -I scripts/mmsys_worlds.py --out "$out/in" --workload motion \
  --pressure-mbps 300,1 --fps 360 --seconds 12 --sizes 320x240 --encode-us 0,14000
mkdir "$out/runs"
for rate in 1 300; do
  for cost in 14000 0; do
    label="$out/runs/link-$rate-enc-$cost"
    nice -n 10 "$CARGO_TARGET_DIR/release/examples/motion_metrics" \
      "$out"/in/*-"$rate"m-*-enc"$cost"-*.world 360 uniform "$label" > "$label.csv"
  done
done
python3 -I scripts/motion_supply.py --out "$out/new" "$out"/runs/*.csv
for file in sender panel changes; do
  cmp "$out/new/$file.csv" "$archive/paired/$file.csv"
done
awk 'FNR==1 && NR>1 {next} {print}' "$out"/runs/*.csv | cmp - "$archive/paired/summary.csv"
python3 -I scripts/mmsys_worlds.py --out "$out/input-budget" --workload motion \
  --pressure-mbps 1,300 --fps 360 --seconds 4 --sizes 1280x720 --encode-us 0 \
  --max-bps 1000000,30000000
mkdir "$out/budget" "$out/size"
for rate in 1 300; do
  for ceiling in 1000000 30000000; do
    label="$out/budget/link-$rate-max-$ceiling"
    nice -n 10 "$CARGO_TARGET_DIR/release/examples/motion_metrics" \
      "$out"/input-budget/*-"$rate"m-*-max"$ceiling"-*.world 360 uniform "$label" > "$label.csv"
  done
done
python3 -I scripts/mmsys_worlds.py --out "$out/input-size" --workload motion \
  --pressure-mbps 1 --fps 360 --seconds 4 --sizes 640x360 --encode-us 0
label="$out/size/link-1-640x360"
nice -n 10 "$CARGO_TARGET_DIR/release/examples/motion_metrics" \
  "$out"/input-size/*.world 360 uniform "$label" > "$label.csv"
python3 -I scripts/motion_supply.py --out "$out/links" "$out"/budget/*.csv "$out"/size/*.csv
for file in sender panel changes; do
  cmp "$out/links/$file.csv" "$archive/links/$file.csv"
done
awk 'FNR==1 && NR>1 {next} {print}' "$out"/budget/*.csv "$out"/size/*.csv | cmp - "$archive/links/summary.csv"
```

## 验证记录和后续门槛

- 先在原始 22 次发送上检查有效上限，发现没有一次降低。手算刷新归属，再让脚本逐项对齐。最初缺少离线程序和两路快照。新增反例还抓到同刻完成后开编被错误拒绝、上一帧未完成却通过门控、提前开编三项校验缺口，修复后 Python 十项通过。
- CPU 和调节器 11 项通过。E2E `motion::` 常规 6 项通过，另跑默认忽略的两项 `legacy_240` 也通过。修改文件通过 rustfmt 和差异空白检查。构建时未改动的 `peerdesk-net` 有 4 项告警。环境没有 crapper、dryer、mutator，未跑这三项。未跑全仓覆盖率、完整 ms144 或实机验收。
- 高刷回放 `89df120d4d4a0864` 与原实验的同档 360 零耗时汇总、采集表、采样表逐字节相同，1,339 行逐帧表的原有列前缀一致。另将 `36c5baef6a85c869` 回放两次，汇总、采集、上限、逐帧、采样五张表逐字节一致。机器墙钟不参与判定。其余 21 条旧路径仅复算旧明细，没有全部重编。
- 本轮未提交控制候选，不据此宣称超过 `v1-codex@7ebd23e5`。下一步应在 `a3d393fdd1da5f41` 拆出关键帧、在途字节上限与节奏器的逐拍证据。先保持原有各列相同，再用独立实验分支检查是否能缩短首次全尺寸帧等待。任何控制改动都需对照旧版逐世界、种子、阶段验证输入响应、画质、流量、冻结和计算开销，按[交接门槛](../HANDOFF.md)验收。本轮回退可停用独立例子和脚本，去掉观测提交时先撤 E2E 接入再撤只读查询。

```sh
nice -n 10 cargo --config "$opt" test --locked --release -p peerdesk-core --lib -- \
  --test-threads 1 governor::tests:: cpu::tests::
nice -n 10 cargo --config "$opt" test --locked --release -p peerdesk-e2e --lib motion:: -- --test-threads 1
nice -n 10 cargo --config "$opt" test --locked --release -p peerdesk-e2e --lib motion:: -- --test-threads 1 --ignored
```
