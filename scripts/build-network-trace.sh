#!/usr/bin/env bash
# 构建只用于 H.264 单场及批量诊断的 trace 和 batch。只改临时副本，目标目录和产品构建隔离。
set -euo pipefail
cd "$(dirname "$0")/.."
if [[ $# -lt 1 ]]; then
  echo '用法：bash scripts/build-network-trace.sh 输出目录 [--features H264实验开关]' >&2
  exit 2
fi
mkdir -p "$1"
dest=$(cd "$1" && pwd)
shift
work=$(mktemp -d "$dest/source.XXXXXXXX")
export CARGO_TARGET_DIR="$dest/build"
cargo build --locked --manifest-path scripts/trace-functions/Cargo.toml
git ls-files -z | tar --null -T - -cf - | tar -C "$work" -xf -
git describe --always --abbrev=40 --dirty >"$dest/revision"
printf '%s\n' "$@" >"$dest/build-options"
cd "$work"
touch .trace-copy
shopt -s globstar nullglob
sources=(crates/core/src/{adaptive,cc/mod,estimator,framecc,governor,media,pacer,policy,probe,scale,sim,stage_feedback,transport}.rs
         crates/core/src/{cc,framecc,media,path,stage_feedback}/**/*.rs
         crates/e2e/src/{lib,session,flow,decode_clock,encode_time,decode_time}.rs
         crates/e2e/src/session/**/*.rs
         crates/media/src/{backend,converge,qp,soft,content}.rs)
# 同一个文件只能插一次。测试不是仿真的运行路径。
mapfile -t files < <(printf '%s\n' "${sources[@]}" | LC_ALL=C sort -u | grep -vE '/tests/|tests?\.rs$')
"$CARGO_TARGET_DIR/debug/peerdesk-trace-functions" "${files[@]}"
cargo build --locked --release -p peerdesk-e2e --example trace --example batch "$@"
for tool in trace batch; do
    cp "$CARGO_TARGET_DIR/release/examples/$tool" "$work/$tool.ready"
    mv "$work/$tool.ready" "$dest/$tool"
done
cp functions.csv "$dest/"
echo "追踪构建完成 $dest/trace"
