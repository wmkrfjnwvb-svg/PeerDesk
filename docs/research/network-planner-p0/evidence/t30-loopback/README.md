# T30 Linux 软件像素回环单场诊断

基线为 perf/unified-network-planner 的 7a35f5b12226392605399a7e29347284b9170a3d。只取同仓的 t30.patch.gz 累计补丁，另加 trace-only.patch.gz 把现有 encode_start 和 decode_start 的保留值设成内联位。未改时钟、未增加追踪事件。lifecycle.patch.gz 为另行验证的两项纯测试，办公计时程序先于该测试补丁构建。Rust 1.97.0，Linux x86_64，4 CPU 配额。计时程序 SHA-256 为 1f227c3e2d458661dd15129d8fbea94a9975eaf34dbe478a2ec4de4ec2c1756c。构建日志确认本地 5 个目标均重新编译。复现使用独立 target，产物摘要可能因路径及环境改变。

## 复现方法

在本目录执行 `export E="$PWD"`，然后切到基线的干净独立工作树根目录执行下列命令。不要在合并分支上应用。

```bash
set -eo pipefail
export PEERDESK_ROOT="$PWD"
test "$(git rev-parse HEAD)" = 7a35f5b12226392605399a7e29347284b9170a3d
test -z "$(git status --porcelain)"
r=docs/research/network-planner-p0
echo "5852b2378a8bea6e92e16424cd49785650b045b746c54c7bd9ef5bdd4fb7b0f1  $r/evidence/t30-handoff/t30.patch.gz" | sha256sum -c -
gzip -dc "$r/evidence/t30-handoff/t30.patch.gz" | git apply
gzip -dc "$E/trace-only.patch.gz" | git apply
python3 -B "$E/test_pixels.py"
d=$(mktemp -d)
bash "$E/rebuild.sh" "$d/bin"
# 确认无并发编译、测量和仿真后，只跑正序一对
python3 -B "$E/pixels.py" "$d/ac" --exe "$d/bin/office-trace"
# 必要时同场反序检查，仅用于定位首次分歧
python3 -B "$E/pixels.py" "$d/ca" --reverse --exe "$d/bin/office-trace"
```

每次运行后可去掉 --exe 及其值，从原日志重算，反序仍需 --reverse。计时必须用新目录。退出 2 表示本对汇总不通过。即使退出 0，也需另看变晚笔数和新增超时。使用 `python3 -B "$E/paired.py" "$E/ac.csv.gz" "$d/ac-diff.csv"` 从脱敏阶段数据生成配对表，反序替换 ac 为 ca。保留全部输入，最近秩 P95 为 72 笔中第 69 个排序值。间隔从相邻首图时钟差计算，CSV 的微秒分段独立取整，最大间隔与原始 Rust 摘要可能相差 1–2 µs。

纯测试另在该独立工作树执行，勿与测量重叠。

```bash
gzip -dc "$E/lifecycle.patch.gz" | git apply
export CARGO_TARGET_DIR="$d/bin/target"
PEERDESK_INLINE_RGB=1 cargo test --locked -p peerdesk-net --features input-trace --lib -- --include-ignored --test-threads=1 host::tests::inline_rgb
```

## 边界与读法

双方使用 callback_b_rtt40 明确协商 B，双向各至少 20 ms，真实解码像素确认操作。环境 PEERDESK_LOSSLESS_INPUT、PEERDESK_TEST_RECYCLE、PEERDESK_INLINE_TILE 均为 1，PEERDESK_FOREGROUND 为 0，a1 与 c1 唯一切换 PEERDESK_INLINE_RGB 从 0 到 1。a1 已含 T29 的试验，无法替代未打补丁程序。表中 rgb、tile 为实际内联标记，miss 为内联试编后回退标记，时间均为 µs，PSNR 为 dB。脱敏表仅保留合成数据和聚合计数，未包含原始会话日志。禁止将亮度上限 99 dB 外推到真实纹理和硬编。仅作诊断，不得据此晋升或声称完成 Windows 控 Mac 实机验收。

## 两次结果

runs.csv、ac.csv.gz 和 ca.csv.gz 分别保留原时钟汇总、正序和反序逐笔证据。下表全部按对照 a1 → 候选 c1 排列，时间单位为 ms。每场 72 笔，76 帧、13,509 字节、0 过期、0 坏帧、0 乱序；四场 PSNR 均为 99 dB，上下两对内部的画面载荷摘要逐次一致。内联编码 0→71 次，内联解码两侧均 71 次，未观察到试编回退。

| 执行顺序 | 结束 RTT | 操作 P95 | 超 60 ms 笔数 | 最大首图间隔 | 读图 P95 | 编码排队 P95 | 变晚笔数 |
|---|---|---|---|---|---|---|---|
| a1 后 c1 | 43.335→42.410 | 61.480→59.903 | 8→3 | 184.260→182.163 | 4.208→0.930 | 0.132→0.003 | 23 |
| c1 后 a1 | 42.473→42.628 | 59.276→60.128 | 3→4 | 185.447→186.605 | 1.773→3.454 | 0.145→0.017 | 42 |

- 正序新增超时 #2 和 #32。#2 取图点前候选累计快 0.321 ms，读图 0.727→2.739 ms，读图 CPU 0.726→2.717 ms，随后才首次内联编码。#32 上行已经多 1.175 ms。
- 反序首笔变晚 #4，重绘多 0.215 ms。新增超时 #12、#46、#47。#12 第 16 帧即候选 P95 及最大间隔位置。到取图点前快 0.336 ms，读图 1.773→4.790 ms，CPU 1.774→4.791 ms，编码排队 0.065→0.017 ms，解码 0.024→1.306 ms。全程 56.505→60.128 ms。最大回退 #46 共 14.142 ms，先在上行多 2.927 ms。两次计时窗口均未新增 cgroup 节流。
- 两对中后运行的一侧读图 P95 更低，无法仅凭两对证明因果。内联缩短编码排队，但逐轮时延及间隔未通过，保留反序退出码 2，拒绝扩大。未做无跟踪验收、跨场景和实机验证。下一步在同一场记录读图是否实际复用旧画布、CPU 核号、分配与清底阶段，不更改输入时钟或扣减等待。
