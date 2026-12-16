#!/usr/bin/env bash
# 在仓库根目录运行。仅比较相同输入的决策，不编解码或计入固定世界验收。
set -euo pipefail
here=$(dirname "$0")
python3 - "$here/limits.rs" <<'PY'
from pathlib import Path
from subprocess import run
from tempfile import TemporaryDirectory
from hashlib import sha256
import sys

with TemporaryDirectory() as tmp:
    path = Path(tmp)
    (path / 'main.rs').write_bytes(Path(sys.argv[1]).read_bytes())
    for rev, mode in [('b58a69c', 'legacy'), ('0999b5c', 'shape')]:
        source = run(['git', 'show', rev + ':crates/media/src/qp.rs'], capture_output=True, check=True)
        (path / 'qp.rs').write_bytes(source.stdout)
        run(['rustc', '--edition=2021', '--cfg', mode, '-O', 'main.rs', '-o', 'check'], cwd=path, check=True)
        out = run([path / 'check'], stdout=-1, check=True).stdout
        digest = sha256(out).hexdigest()
        print(rev, out.count(b'\n'), digest)
        if digest != '09d8b7d9d4e85c14fd8cc5cf936149e9cf340ce808e2e44e57994024adc057d8':
            raise SystemExit("QP 决策输出发生变化")
PY
