"""在单核执行两版真实闭环。每次单独启动进程，含建场、编解码、计时和日志。"""
import csv
from pathlib import Path
import resource
import subprocess
import sys
import time

root = Path(sys.argv[1]).resolve()
source = Path(sys.argv[2]).read_text()
out = csv.writer(sys.stdout, lineterminator="\n")
out.writerow("view round mode user_us system_us cpu_us wall_us".split())
for view in ("publish", "display"):
    world = root / f"measure-{view}.world"
    # 共9帧，到首次发布后、首个包到达前结束。120帧含接收回解和后继细化。
    world.write_text(source.replace("frames=298", "frames=7" if view=="publish" else "frames=118"))
    for n in range(7):
        for mode in (["low", "main"] if n%2 else ["main", "low"]):
            start = resource.getrusage(resource.RUSAGE_CHILDREN)
            t0 = time.monotonic_ns()
            trace_dir = root/f"measure-{view}-{mode}"
            subprocess.run([root/f"trace-{mode}","--departures","--encode",world,trace_dir], check=True, stdout=subprocess.DEVNULL)
            wall = (time.monotonic_ns() - t0) // 1000
            end = resource.getrusage(resource.RUSAGE_CHILDREN)
            with (trace_dir/"frames.csv").open() as file:
                rows = list(csv.DictReader(file))
                assert rows[0]["encoded_us"]=="291732"
                assert (rows[0]["shown_us"]=="NA")==(view=="publish")
            user = round((end.ru_utime-start.ru_utime)*1e6)
            system = round((end.ru_stime-start.ru_stime)*1e6)
            if n:
                out.writerow([view,n,mode,user,system,user+system,wall])
