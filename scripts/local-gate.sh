#!/usr/bin/env bash
# 本地跑一遍和 CI 的 Linux 任务一样的门槛（格式、严格 lint、覆盖率含全部测试、端到端），只把汇总写进一个文件。
#
# 用法：scripts/local-gate.sh <输出目录>
# 输出目录里：fmt.log、clippy.log、coverage.log、e2e.log（原始输出，出问题再看），summary.txt（每步的退出码和关键行）。
# 推送前先跑这个（CLAUDE.md“先本地后 CI”），用后台命令跑、等它结束，不用盯着原始输出。
#
# 磁盘：覆盖率的插桩产物很大（整个工作区约 9 GB），跑完就删掉 `target/llvm-cov-target`；开始前空间不到 12 GB 就不跑，直接说明。
set -uo pipefail
cd "$(dirname "$0")/.."

out=${1:?用法：scripts/local-gate.sh <输出目录>}
mkdir -p "$out"
summary="$out/summary.txt"
: >"$summary"

free_gb=$(df --output=avail -BG . | tail -1 | tr -dc 0-9)
if [ "${free_gb:-0}" -lt 12 ]; then
    echo "磁盘只剩 ${free_gb} GB，覆盖率要约 9 GB，先清理再跑" | tee -a "$summary"
    echo "done" >>"$summary"
    exit 2
fi

export CARGO_INCREMENTAL=0

cargo fmt --all -- --check >"$out/fmt.log" 2>&1
echo "fmt rc=$?" >>"$summary"

cargo clippy --workspace --all-targets -- -D warnings >"$out/clippy.log" 2>&1
rc=$?
echo "clippy rc=$rc" >>"$summary"
[ $rc -ne 0 ] && grep -E "^(error|warning)" "$out/clippy.log" | sort | uniq -c | head -20 >>"$summary"

./scripts/coverage.sh --no-fail-fast >"$out/coverage.log" 2>&1
rc=$?
echo "coverage rc=$rc" >>"$summary"
grep -E "^TOTAL" "$out/coverage.log" >>"$summary"
# 失败的测试（--no-fail-fast 时每个都列出来）
grep -E "^test .* FAILED$|^failures:$|panicked at" "$out/coverage.log" | head -20 >>"$summary"
rm -rf target/llvm-cov-target

cargo test --release -p peerdesk-e2e --no-fail-fast -- --test-threads 2 >"$out/e2e.log" 2>&1
rc=$?
echo "e2e rc=$rc" >>"$summary"
grep -E "^test result:" "$out/e2e.log" | sort | uniq -c >>"$summary"
grep -E "^test .* FAILED$|panicked at" "$out/e2e.log" | head -20 >>"$summary"

echo "done" >>"$summary"
