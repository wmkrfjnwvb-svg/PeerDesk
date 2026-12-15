#!/usr/bin/env bash
# 仅供 ms-05719 种子 11 的离线因果复核。不能把这个副本拿来做基准或打包。
set -euo pipefail
if [[ $# != 2 || ! -f "$1/.trace-copy" || -e "$1/.git" ]]; then
  echo "用法：bash replay_loss.sh 本次插桩副本 新目录" >&2
  exit 2
fi
mkdir "$2"
dest=$(cd "$2" && pwd)
cp -R "$1" "$dest/isolated"
cd "$dest/isolated"
python3 -I - <<'PY'
from pathlib import Path

path = Path("crates/core/src/sim.rs")
src = path.read_text()
# 先按原逻辑抽签。只改一个被随机丢弃的数据报，补算抖动不移动共享随机流。
changes = {
    'if !link.up || self.rng.chance(link.loss_permille) {': '''
        let lost = !link.up || self.rng.chance(link.loss_permille);
        let selected = std::env::var("AUDIT_DATAGRAM").is_ok_and(|arg|
            arg == format!("{from},{to},{},{}", self.now.micros(), size_bytes));
        if selected {
            assert!(link.up && lost && !link.fifo_jitter && link.spikes.is_none()
                && link.doze.is_none() && link.busy.is_none() && link.batch_us == 0);
            eprintln!("restored,{from},{to},{},{size_bytes}", self.now.micros());
        }
        if lost && !selected {''',
    'let jitter = self.rng.below(link.jitter_us.saturating_add(1));': '''
        let jitter = if selected {
            self.rng.clone().below(link.jitter_us.saturating_add(1))
        } else {
            self.rng.below(link.jitter_us.saturating_add(1))
        };''',
}
for before, after in changes.items():
    if src.count(before) != 1:
        raise ValueError(before)
    src = src.replace(before, after)
path.write_text(src)
PY
export CARGO_TARGET_DIR="$dest/build"
cargo build --locked --release -p peerdesk-e2e --example trace \
  --features h264-link-service,h264-batch-confidence,h264-stationary-band
replay() {
  local tag=$1 datagram=$2
  AUDIT_DATAGRAM="$datagram" "$dest/build/release/examples/trace" --network --temporal \
    crates/e2e/bench/ms144/worlds/c2f111ab04790e8f.world "$dest/$tag" 2>"$dest/$tag.log"
  if [[ -n "$datagram" ]]; then
    [[ $(grep '^restored,' "$dest/$tag.log") == "restored,$datagram" ]]
  else
    ! grep '^restored,' "$dest/$tag.log"
  fi
}
replay unchanged ''
replay fb188 1,0,8980000,64
replay rtx1061 0,1,8967271,381
replay data1050 0,1,8866578,381
replay parity1051 0,1,8866578,387
