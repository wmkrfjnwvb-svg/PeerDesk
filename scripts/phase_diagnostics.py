"""先让原比较器给出退出码。"""
from pathlib import Path
import runpy
import sys

gate = runpy.run_path(str(Path(__file__).with_name("compare_desktop_metrics.py")))
try:
    issues = list(gate["regressions"](*gate["paired_metrics"](*sys.argv[1:])))
except ValueError as error:
    print(error, file=sys.stderr)
    raise SystemExit(2)
raise SystemExit(int(bool(issues)))
