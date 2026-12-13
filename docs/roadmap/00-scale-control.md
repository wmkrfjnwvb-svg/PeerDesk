# 在 H.264 lab 对照上验证升档证据

固定 lab `420162c` 与独立分支代码 `acafbeb`。两边分别构建。按同一开关配对，普通对普通，`--temporal` 对 `--temporal`。实验未修改 lab、主线、世界、比较器、原测试断言和 E2E。

## 只移植控制逻辑

`420162c` 和上一轮候选 `b35df02` 的共同祖先为 `acdc58b`。取 `acdc58b..b35df02` 中核心源码和两份测试共七个文件的净差异。lab 将收包与采纳拆开，故[样本可用时刻](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/acafbebb5d3af5078235a054d9d583f32c99c20a/crates/core/src/framecc.rs#L829)取自 `ClosedFrames.at`，即本地收包报告进入网络控制器时刻。保留 lab 的补片选择、主动请求、帧准入和同源显示路径。未加入静止定时重查或提前报告中洞。

- [FrameCc](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/acafbebb5d3af5078235a054d9d583f32c99c20a/crates/core/src/framecc.rs#L506) 将瓶颈实测、独立下界、依赖计划节奏或缺片的样本分开。原始样本与平滑目标、起探最大下界分别保留。
- [Network](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/acafbebb5d3af5078235a054d9d583f32c99c20a/crates/core/src/media/network.rs#L74) 从逐包去重结果记录最近原片缺口，按交网时刻和帧号比较。较新的缺口能撤销旧的下界，即使该帧不够大，无法产生调速样本。每份报告增加一次扫描。
- [MediaSender](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/acafbebb5d3af5078235a054d9d583f32c99c20a/crates/core/src/media.rs#L941) 对 H.264 使用独立证据。动态升档时若关键帧晚于采纳的样本，先查当前关键帧的实际交付，限制可借用的旧目标。静止升档先撤销旧资格、再处理 ACK，之后才允许授予新资格。原有探测独立进行。
- [ScalePolicy](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/acafbebb5d3af5078235a054d9d583f32c99c20a/crates/core/src/scale.rs#L153) 只新增当前关键帧的像素资格期限与在途损失标记。若关键帧在途期间发生损失，后继原片提供的像素资格只能在原静止窗口借用。既有关键帧耗时约束保留。

[原五条测试](evidence/2026-12-13/scale-control/five.txt)在 lab 上单独复验为 0/5，移植后同五条 5/5。两份新增回归共 14 条。候选完整核心库 599/599，`cargo fmt --all -- --check` 和核心 Clippy 通过。构建 E2E 示例时两端均有 `peerdesk-net` 的四条既有警告。

## 阶段及逐帧

[字节数和 SHA-256 对照](evidence/2026-12-13/scale-control/manifest.csv)的每个 `byte_equal` 都直接比较原始文件。下表四组单独用 `cmp` 验证阶段表和逐帧表。下表按一端计数。

|开关与世界|阶段|实际显示|阶段表 / 逐帧表|达到 36 dB 后回落|未通过画质检查的源画面|
|---|---:|---:|---|---:|---:|
|普通静止 8 场|8|284|逐字节相同|7|7|
|普通交互 45 场|129|1,629|逐字节相同|4|17|
|同源静止 8 场|8|284|逐字节相同|0|0|
|同源交互 45 场|129|1,629|逐字节相同|0|13|

普通和同源分别与归档 `7ebd23e5`、`e60a0e5` 的对应阶段和逐帧文件解压后逐字节相同。每组的 `paired_frame_display.py` 返回 0。静止组的 `compare_desktop_metrics.py` 返回 0，交互组返回 2，两端各有 33 个静止段缺少 `sharp_ms`，不能认作通过。每组的 `frame_quality.py` 输出三份报告也分别相同，只有同源静止组绝对画质通过。交互组中已有 7 个源画面从未达到 36 dB、6 个只见旧画面，855 次变化中 793 次在窗口内得到覆盖、62 次未覆盖。

## ms-09235 / 4 和 / 12

[四组配对](evidence/2026-12-13/scale-control/pairs.csv)的会话指纹和除墙钟外所有字段均相同，两次严格比较各为 2 场零退化。普通组[对照](evidence/2026-12-13/scale-control/lab-default.csv)和[候选](evidence/2026-12-13/scale-control/control-default.csv)，同源组[对照](evidence/2026-12-13/scale-control/lab-temporal.csv)和[候选](evidence/2026-12-13/scale-control/control-temporal.csv)保留原始计时列。

|种子|普通指纹|同源指纹|帧 / 关键帧|最长等待 ms|发送 B|
|---|---|---|---:|---:|---:|
|4|9f84ca7b37ab14ba|4a68565e387f686e|530 / 3|151.4|6,786,797|
|12|e299031495f6db1f|d9b2bff6bd18b66e|557 / 4|139.8|6,975,304|

每组另以 `trace --departures --encode` 验证 10 份文件。逐帧、阶段、机会、节奏、收包、反馈、debug、features、trace 共 36 份逐字节相同。4 份原始 [encode.log](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/acafbebb5d3af5078235a054d9d583f32c99c20a/crates/media/src/lib.rs#L2188) 均有差异。逐行逐字段检查，只涉及初始化墙钟 `setup_us` 和首次编码墙钟 `first_us`。[编码日志核对表](evidence/2026-12-13/scale-control/encode.csv)中将这两字段的十进制数字替换为 `<elapsed>` 后逐字节相同，保留 `NA`、`retry_us`、仿真时刻和所有作业字段。

普通和同源之间本来就有区别。种子 12 的模糊时间在两次构建中均为普通 12,063 ms、同源 11,547 ms。两次构建内均未恢复原先缺失的前三段。

本轮未重跑 144 场，不沿用其他提交的完整表作为本分支验收。结论限于上述 Linux 软件 H.264 回放，平台和实机未验证。

## 复验

在两个固定提交各自的干净工作树运行以下命令，分别保留临时输出目录。请先把 `five_txt` 指向本次证据里的 `five.txt` 绝对路径。原 lab 的五项命令应返回非零。批量表保留墙钟原值，比较时仅排除 `wall_ms`。

```bash
unset PEERDESK_ESTIMATOR
export LC_ALL=C CARGO_BUILD_JOBS=1 CARGO_INCREMENTAL=0 CARGO_TARGET_DIR="$PWD/target"
export CARGO_PROFILE_RELEASE_LTO=false CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16
mapfile -t five < "$five_txt"
cargo --config 'profile.release.package.peerdesk-core.opt-level=0' test --locked --release -p peerdesk-core --lib -- --exact "${five[@]}" --test-threads 1
# 下列完整检查只对候选执行
cargo test --locked --release -p peerdesk-core --lib -- --test-threads 1
cargo fmt --all -- --check
cargo clippy --locked --release -p peerdesk-core --lib --tests --no-deps -- -D warnings
```

```bash
unset PEERDESK_ESTIMATOR
export LC_ALL=C CARGO_BUILD_JOBS=1 CARGO_INCREMENTAL=0 CARGO_TARGET_DIR="$PWD/target"
export CARGO_PROFILE_RELEASE_LTO=false CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16
cargo --config 'profile.release.package.peerdesk-e2e.opt-level=3' build --locked --release -p peerdesk-e2e --example desktop_metrics --example batch --example trace
d=$(mktemp -d)
b="$CARGO_TARGET_DIR/release/examples"
src=crates/e2e/bench/mmsys-startup/observations/replay-4fc78650
m=crates/e2e/bench/ms144/worlds
python3 -IB scripts/mmsys_worlds.py --catalog crates/e2e/traces/mmsys24/dev --cases ms24-09002 --out "$d/static" --workload startup --rtt-ms 180 --sizes 1440x900 --seconds 10 --fps 30 --encode-us 150000
python3 -IB scripts/frame_interactions.py "$d/actions"
for mode in default temporal; do
  flags=()
  if [ "$mode" = temporal ]; then flags=(--temporal); fi
  "$b/desktop_metrics" "${flags[@]}" --frames "$d/$mode-static.frames.csv" "$src"/*.world "$src"/drops/*.world "$d"/static/*.world >"$d/$mode-static.csv"
  "$b/desktop_metrics" "${flags[@]}" --frames "$d/$mode-actions.frames.csv" "$d"/actions/*.world >"$d/$mode-actions.csv"
  "$b/batch" --jobs 1 "${flags[@]}" "$m"/{31dbc47f8f2e8a24,4470478e18e2e176}.world >"$d/$mode-ms.csv"
  for h in 31dbc47f8f2e8a24 4470478e18e2e176; do
    "$b/trace" "${flags[@]}" --departures --encode "$m/$h.world" "$d/$mode-$h"
  done
done
```

将两次临时输出目录分别记作 `lab`、`control`。对交互阶段和绝对画质检查保留上文列出的非零结果，逐条核对。

```bash
for mode in default temporal; do
  python3 -IB scripts/paired-compare.py --strict "$lab/$mode-ms.csv" "$control/$mode-ms.csv"
  for group in static actions; do
    a="$lab/$mode-$group"
    b="$control/$mode-$group"
    cmp "$a.csv" "$b.csv"
    cmp "$a.frames.csv" "$b.frames.csv"
    python3 -IB scripts/paired_frame_display.py "$a.frames.csv" "$b.frames.csv"
    python3 -IB scripts/compare_desktop_metrics.py "$a.csv" "$b.csv"
    python3 -IB scripts/frame_quality.py "$a.frames.csv" "$a-quality"
    python3 -IB scripts/frame_quality.py "$b.frames.csv" "$b-quality"
    diff -qr "$a-quality" "$b-quality"
  done
  for h in 31dbc47f8f2e8a24 4470478e18e2e176; do
    diff -qr "$lab/$mode-$h" "$control/$mode-$h"
    cmp <(sed -E 's/(setup_us|first_us)=[0-9]+/\1=<elapsed>/g' "$lab/$mode-$h/encode.log") \
        <(sed -E 's/(setup_us|first_us)=[0-9]+/\1=<elapsed>/g' "$control/$mode-$h/encode.log")
  done
done
```
