# 补得太早与补得太晚

两次独立单场诊断。基线 `9e2ad498`，软件 OpenH264，真实编解码和仿真时钟。两场都没有达到产品验收条件，没有在相邻场景启用。补丁只用于重现实验，产品不读取这些环境变量。

## 720p 办公网，原片还在途中

[原始世界](../../2026-12-17/repair/office720.world)为 3 Mbps、单向 15 ms 加抖动，没有配置随机丢包。对照中的 43 个副本都晚于显示，发送端做决定时只能看到截至当前的送达报告。直接根据连续前缀暂停补发，下一份回报少了几个低排队的包，第三帧可用份额从 9,907 降到 2,476 B。由前一帧的交网和确认时刻扣除旧排队后，原片仍能恢复到 12,237 B，但延迟分位数变差。

|实验|重传片|交网 B|最长等待 ms|变化到显示 P95 ms|亮度 P10 均值 dB|模糊 ms|
|---|---:|---:|---:|---:|---:|---:|
|reference 原有行为|43|532,771|114.2|46.1|27.16|2,384|
|skip 暂缓回报范围外的连续尾片|0|487,854|114.2|53.5|26.34|2,820|
|age 另按已结算原片交网时间折算排队|0|504,998|114.2|46.8|28.01|2,050|
|train 先发完已经开始的原片，再完整发探测串|38|520,589|101.0|49.7|27.13|2,453|
|confirmed 同时要求有合格送达速率和已结算原片|0|469,480|128.3|45.1|27.66|2,184|
|early 探测尾包经过一个往返就允许重查|0|466,437|67.9|50.7|27.28|2,335|
|wake 有新速率回报时重新检查待采集输入|0|469,480|111.0|45.1|27.66|2,184|

对照里第 2 帧的第 5 号原片要等 16 个填充包，109,275 µs 才交网。先发完已经开始的原片可将这帧的显示从 180,843 提前到 129,964 µs。刚完成的探测仍会给下一帧留下旧排队。confirmed 只在没有未确认帧、无损、目标已被这份回报支持时，用本地末包交网到现在扣除往返后的时间折算排队。第 3 帧保持 233,331 µs 采集，但用户的下一次变化要等 128.3 ms 才看到。

wake 在新速率到达后只重查已有输入，不推进源内容，不跳过编码器、节奏和网络准入。第 3 帧从 233,331 提前到 216,035 µs，载荷、QP 和亮度与对照相同。141 帧，仓库原有严格评分 **11 项改善、0 项退步**。下面的额外检查仍不通过。

* 从采集到显示的中位数为 26,277 → 26,063 µs，P95 为 46,699 → 50,325 µs，最大值为 114,177 → 64,925 µs。它与从源内容变化开始计时的指标不同。
* 显示间隔 P95 为 107,800 → 105,271 µs，P99 为 135,590 → 138,754 µs，最大值为 146,144 → 147,656 µs。
* 140 对同采集时刻中，129 张亮度 PSNR 提高，3 张不变，8 张变差。第 4 帧仍在使用先前的 22,237 µs 排队，QP 50 → 51，第一处亮度差在第 5 帧。第 14 帧下降约 1.80 dB。

再把同一份已抵扣的排队沿用到下一帧，分别完全沿用（keep），按原片载荷（payload）、含分片头的原片（body）、含保护的在途字节（protection）扣留服务时长。按载荷计算能把第 4 帧恢复到 QP 50，但后续 26 张同采集画面变差。计入保护则和 wake 有相同的实显结果。下一步应当分开核算已送达的探测与新发原片尚需的服务，核对控制帧实际获得的等待时间和同源画质。

## ms-02560 种子 6，最后一帧的原片与校验都没到

[原始世界](../../../../../crates/e2e/bench/ms144/worlds/00f9a3aeb2f4423d.world)第 184 帧于 9,966,567 µs 发出，1138 号原片和 1139 号校验都丢失。桌面停手后仍有细化请求，直到 10,199,898 µs 才实际发出第 185 帧。接收端先看到下一帧才知道缺了一整帧。10,266,252 µs 补发，10,293,610 µs 才能显示第 186 帧，等待 327.043 ms。

retry 只在已知前一包、末帧单片未获确认、没有后续输入和排队、等待超过反馈及往返时间且仍有补发余量时问一次。10,100,000 µs 交网，10,126,704 µs 显示第 184 帧。第 235 号报告只覆盖两个缺口和这次补片，损失为 666‰。第 185 帧细化目标从 33,788 降到 29,358 B，差 318 B 未达到细化两级需要的 29,676 B。QP 从 20 变成 21。

|实验|冻结|最长等待 ms|重传片|交网 B|变化到显示 P95 ms|亮度 P10 均值 dB|严格退步项|
|---|---:|---:|---:|---:|---:|---:|---:|
|reference|2|327.0|417|6,484,851|94.1|42.06|0|
|retry 提早补一次|1|207.3|595|6,946,344|97.8|40.95|11|
|queue、quote 或 both 单独剥离报价影响|1|207.3|524|6,052,433|81.9|41.24|9|
|parity 直到下份回报保留基础保护|1|207.3|525|6,051,227|81.9|41.24|9|

queue 只按报告后的真实时间折算排队。quote 只在报价时拿掉本次丢包的影响。both 两者都改。三者都恢复第 185 帧的 QP 和载荷，交网时仍按真实反馈保护，第 185、186 帧各多一片校验。parity 还原到基础保护后仍有 9 项退步。改变包数或包序也会改变后续实际命中的网络事件。不能仅凭首个动作的改善推断全程收益，也不能把所有后续差异归咎于首次报价。

## 复核

从仓库根目录运行 `python3 -I docs/roadmap/evidence/2026-12-18/tails/check.py`。各组的 results 为完整评分快照，frames 为全程逐帧摘录，pacing 与 feedback 仅保留首差附近的包与回报。所有数据均来自模拟输入。依赖仓库原版评分脚本。亮度只比较同一采集时刻且两边都显示的画面。显示间隔包含静止时段。

[办公实验补丁](office.patch.gz)和[丢包实验补丁](loss.patch.gz)均以 `9e2ad498` 为基础。各用单独的空目录构建。以下命令重建关键的两组。需要 Linux x64、NASM 和项目构建依赖。

~~~sh
set -eu
dir=$(realpath docs/roadmap/evidence/2026-12-18/tails)
out=$(mktemp -d)
for experiment in office loss
do
  git worktree add --detach "$out/$experiment" 9e2ad498
  (
    cd "$out/$experiment"
    gzip -cd "$dir/$experiment.patch.gz" | git apply -
    export CARGO_TARGET_DIR="$out/target-$experiment"
    export CARGO_PROFILE_RELEASE_LTO=off CARGO_PROFILE_RELEASE_OPT_LEVEL=3 CARGO_PROFILE_RELEASE_CODEGEN_UNITS=8
    cargo build --locked --release -p peerdesk-e2e --example batch \
      --features h264-link-service,h264-batch-confidence,h264-stationary-band
    batch="$CARGO_TARGET_DIR/release/examples/batch"
    if [ "$experiment" = office ]
    then
      ORDER=original RESERVE=settled QUOTE=received FRESH=prefix WAKE=feedback CARRY=control \
      "$batch" --temporal --jobs 1 --archive "$out/wake" --out "$out/wake.csv" \
        docs/roadmap/evidence/2026-12-17/repair/office720.world
    else
      DRAIN=prior PRIOR=age WIRE=receipt \
      "$batch" --temporal --jobs 1 --archive "$out/parity" --out "$out/parity.csv" \
        crates/e2e/bench/ms144/worlds/00f9a3aeb2f4423d.world
    fi
  )
done
~~~
