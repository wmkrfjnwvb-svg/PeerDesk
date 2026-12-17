"""在 Linux 交错执行同一份静态输入，计入工作线程和独立像素参考。"""
import csv
import os
import resource
import subprocess
import sys
from pathlib import Path


def used():
    usage = resource.getrusage(resource.RUSAGE_CHILDREN)
    return usage.ru_stime + usage.ru_utime


def sample(executable, arm, pair):
    env = dict(os.environ, MEASURE="1", SEED="1", RUST_TEST_THREADS="2")
    env.pop("BASE", None)
    if arm == "base":
        env["BASE"] = "1"
    start = used()
    output = subprocess.check_output([executable, "desktop", "--exact", "--nocapture"], env=env, text=True)
    total = round((used() - start) * 1e6)
    rows = [r.split() for r in output.splitlines()]
    times = [int(r[-2]) for r in rows if r[:1] == ["still"]]
    if len(times) != 15:
        raise ValueError(output)
    thread = next(int(r[-1]) for r in rows if r[:1] == ["cpu"]) // 1000
    elapsed = next(int(r[-1]) for r in rows if r[:1] == ["elapsed"])
    return arm, pair, total, thread, elapsed, sum(times), max(times[1:])


if __name__ == "__main__":
    program = Path(sys.argv[1]).resolve()
    writer = csv.writer(sys.stdout, lineterminator="\n")
    writer.writerow(["arm", "pair", "process_us", "thread_us", "wall_us", "encode_us", "peak_delta_us"])
    for i in range(int(sys.argv[2])):
        for side in ("base", "trial")[::(-1)**i]:
            writer.writerow(sample(program, side, i))
