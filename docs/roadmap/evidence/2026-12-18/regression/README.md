# 同配置复核编码预算与压力恢复

本批使用 Linux x86-64、OpenH264 软件编解码、NASM 与仿真时钟。三次分别构建，代码起点为 `31ca19ee`，持续压力退档修正为 `9e2ad498`，把长空闲和软件忙时分开的版本为 `76038311`。各次检出独立使用 Cargo 构建目录。命令中的相同开关对三版都启用。结果按世界哈希配对。

## 固定 144 场

以 `ms-05729` 种子 4 开始，再验同组 11 场，每组通过后验证下一组。每版 144 次真实软件编解码，全程记录交网和反馈，合计 432 次运行。各版的 144 个结果指纹、所有非 `wall_ms` 字段与逐场 `frames.csv` 文件 SHA-256 完全相同，与 [12 月 17 日开发配置](../../2026-12-17/ms144/now.csv)比较结果也一致。旧冻结表仍有 **978 项改善、768 项退步，退步涉及 108 场**。没有改写冻结表、结果指纹或评分门槛。

|对照|逐项改善|逐项退步|不同指纹|不同逐帧摘要|
|---|---:|---:|---:|---:|
|阶段起点 → 长空闲修正|0|0|0|0|
|持续压力修正 → 长空闲修正|0|0|0|0|

这批世界没有配置真实设备的编码耗时。真实软件编码、虚拟发送时钟和独立的主机耗时统计分开记录。零差说明已有回放的行为被保留。软件编码速度、停手后的误降和持续积压时的恢复需要分别查[闭环拖动](../drag/README.md)、[忙闲边界](../adaptive/idle.md)与[突降实验](../adaptive/README.md)。默认 CI 的 `ms-02560` 和首图清晰度门槛仍须单独验收。

## 复核与重新生成

从仓库根目录运行以下命令。离线复核使用原来的严格评分函数，另查所有非墙钟字段、指纹和三份逐帧摘要。摘要是在原始运行目录对整个帧表计算的。核验存档不含原始逐包记录，重新生成可逐场计算 SHA-256 再与清单核对。

~~~sh
python3 -I docs/roadmap/evidence/2026-12-18/regression/check.py --fixed-only
~~~

[阶段起点表](ms/31ca19ee.csv.gz) · [持续压力表](ms/9e2ad498.csv.gz) · [长空闲表](ms/76038311.csv.gz) · [帧表摘要](ms/frames.sha256.csv.gz)

在每次独立检出中使用新的输出目录。原始归档只保存在工作区，重新生成需要足够的磁盘。

~~~sh
set -eu
out=$(mktemp -d)
export CARGO_TARGET_DIR="$out/target"
nasm -v
cargo build --locked --release -p peerdesk-e2e --example batch \
  --features h264-link-service,h264-batch-confidence,h264-stationary-band
"$out/target/release/examples/batch" --temporal --jobs 4 --archive "$out/traces" \
  --out "$out/results.csv" crates/e2e/bench/ms144/worlds
sha256sum "$out"/traces/*/frames.csv
~~~

三份实际执行文件的 SHA-256 如下。构建路径和工具链也会影响二进制摘要，重新构建时以输入、开关和回放结果核对行为。

~~~text
31ca19ee  b5f44d6f0d5aa6decbd174ab4a5d05fe682b7a64e4d01bc37707f1a9a9bad516
9e2ad498  db93bcaf3734125db6230965d56c33c14988a20ee8120df311aa1b483cee2d6e
76038311  6fffb7996b107633959147edfa2bc17144ec0d30016c3d965b79b4fc3e733316
~~~
