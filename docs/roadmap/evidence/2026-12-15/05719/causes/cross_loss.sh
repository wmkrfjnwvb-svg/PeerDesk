#!/usr/bin/env bash
# 仅做固定世界的收发抽签归因。两个 git archive 都是临时副本，不在产品中读取仿真数据。
set -euo pipefail
if [[ $# != 1 ]]; then
  echo "用法：在仓库根目录 bash cross_loss.sh 新目录" >&2
  exit 2
fi
mkdir "$1"
dest=$(cd "$1" && pwd)
world="$PWD/crates/e2e/bench/ms144/worlds/c2f111ab04790e8f.world"
patch="$PWD/docs/roadmap/evidence/2026-12-14/05719/93aaefc-observe.patch.gz"
build() (
  local name=$1 revision=$2
  shift 2
  mkdir "$dest/$name"
  git archive "$revision" | tar -xf - -C "$dest/$name"
  cd "$dest/$name"
  if [[ "$name" == historical ]]; then
    gzip -dc "$patch" | git apply -
  fi
  python3 -I - <<'PY'
from pathlib import Path

file = Path("crates/core/src/sim.rs")
text = file.read_text()
before = "if !link.up || self.rng.chance(link.loss_permille) {"
if text.count(before) != 1:
    raise ValueError("sim.rs 版本不匹配")
# 只改从同一操作的首个正向包起的随机流位置，两个版本已在途的包保持原样。
file.write_text(text.replace(before, """
        let at = self.now.micros();
        if from == 0 && at == 8_866_578 && matches!(size_bytes, 390 | 381) {
            eprintln!("cursor,{}", self.rng.state);
            if let Ok(next) = std::env::var("AUDIT_SEED11_CURSOR") {
                self.rng.state = next.parse().unwrap();
            }
        }
        let state = self.rng.state;
        let dropped = !link.up || self.rng.chance(link.loss_permille);
        if at <= 9_060_000 {
            eprintln!("draw,{at},{from},{size_bytes},{state},{dropped}");
        }
        if dropped {"""))
PY
  CARGO_TARGET_DIR="$dest/$name/target" cargo build --locked --release -p peerdesk-e2e --example trace "$@"
)
run() {
  local src=$1 tag=$2 args=()
  if [[ "$src" == current ]]; then args=(--temporal --encode --departures); fi
  "$dest/$src/target/release/examples/trace" "${args[@]}" "$world" "$dest/$tag" 2>"$dest/$tag.log"
  [[ $(grep -c '^cursor,' "$dest/$tag.log") == 1 ]]
}
unset AUDIT_SEED11_CURSOR
build historical 93aaefc03dc7fa8a68dc68a2a3c28dde680691b0
build current 25cdf7fd7d01aa4a02ce31dec3b6e1d24ed7ca2f --features h264-link-service,h264-batch-confidence,h264-stationary-band
run historical old
run current new
AUDIT_SEED11_CURSOR=$(awk -F, '$1=="cursor" {print $2}' "$dest/new.log") run historical old_with_new
AUDIT_SEED11_CURSOR=$(awk -F, '$1=="cursor" {print $2}' "$dest/old.log") run current new_with_old
# 单独记录交换后新的最大等待。确认开追踪不改变结果。
AUDIT_SEED11_CURSOR=$(awk -F, '$1=="cursor" {print $2}' "$dest/old.log") \
  "$dest/current/target/release/examples/trace" --network --temporal "$world" "$dest/recheck" 2>"$dest/recheck.log"
cmp "$dest/new_with_old/phases.txt" "$dest/recheck/phases.txt"
cmp "$dest/new_with_old/pacing.csv" "$dest/recheck/pacing.csv"
