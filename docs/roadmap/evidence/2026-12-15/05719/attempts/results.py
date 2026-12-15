"""区分切窗本身、剩余会话和抽签位置。只读固定版本结果。"""

import sys
from pathlib import Path

sys.path[:0] = [
    str(Path(__file__).resolve().parents[1] / sub) for sub in ("causes", "order")
]
from audit import control, frozen, load, lost, v1, value
from causes import Trace, waits
from verify import HERE, read, require, save


def frame(trace, number):
    (r,) = (f for f in trace.frames if f["frame_id"] == number)
    return r


def measured(old, new, record):
    seed = int(record["seed"])
    number = record["frame"]
    a, b = [Trace(p / f"s{seed}", seed) for p in (old, new)]
    x, y = [frame(t, number) for t in (a, b)]
    for k in ("captured_us", "payload_bytes", "luma_psnr_db"):
        require(x[k] == y[k], f"{seed} 输入或显示内容变化 {k}")
    require(x["shown_us"] == record["before_us"], f"{seed} 基准完成时刻不同")
    max_us, change, shown = waits(b)[-1]
    trigger = frame(b, str(shown))["trigger_frame"]
    coded = [p for p in b.sent if p["kind"] == "rtx" and int(p["wire_bytes"]) == 1200]
    require(all(p["frame"] == number for p in coded), "另一次操作也在发送增量校验")
    return {
        "seed": seed,
        "frame": number,
        "payload": x["payload_bytes"],
        "luma_db": x["luma_psnr_db"],
        "extra_rows": len(coded),
        "first_us": coded[0]["at_us"],
        "predicted_us": record["saving_us"],
        "actual_us": int(x["shown_us"]) - int(y["shown_us"]),
        "old_wait_us": int(x["shown_us"]) - int(x["captured_us"]),
        "new_wait_us": int(y["shown_us"]) - int(y["captured_us"]),
        "retry_delta": int(y["retry_bytes"]) - int(x["retry_bytes"]),
        "new_max_us": max_us,
        "operation_us": change,
        "trigger": trigger,
        "shown": shown,
    }


def cross_check(base, trial, cross):
    old = load(cross / "front-cross.csv")
    new = load(cross / "rs-cross.csv")
    state = dict(trial)
    state.update(new)
    draw = dict(base)
    draw.update(old)
    for k, m in sorted(
        lost(base, trial), key=lambda x: (int(base[x[0]]["seed"]), x[1])
    ):
        yield {
            "seed": base[k]["seed"],
            "metric": m,
            "base": value(base[k], m),
            "new_cursor": value(draw[k], m),
            "new_state": value(state[k], m),
            "trial": value(trial[k], m),
            "worse_cursor": int((k, m) in lost(base, draw)),
            "worse_state": int((k, m) in lost(base, state)),
        }


def run(old, new, table, cross, dest):
    dest.mkdir()
    current = {k: v for k, v in control.items() if v["name"] == "ms-05719"}
    trial = load(table)
    require(len(current) == 12 and current.keys() == trial.keys(), "缺少世界")
    records = read(HERE / "queued.csv")
    active = {r["seed"] for r in records}
    for k, r in trial.items():
        if r["seed"] not in active:
            require(
                all(
                    v == current[k][field]
                    for field, v in r.items()
                    if field != "wall_ms"
                ),
                "外部场景被改变",
            )
        else:
            fingerprint = (
                (new / ("s" + r["seed"]) / "phases.txt").read_text().split()[-1]
            )
            require(r["fingerprint"] == fingerprint, "批量和单独运行不同")
    changes = list(cross_check(current, trial, cross))
    save(dest / "changes.csv", changes)
    save(dest / "display.csv", [measured(old, new, r) for r in records])
    for n in ("changes.csv", "display.csv"):
        if (HERE / n).exists():
            require(
                (HERE / n).read_bytes() == (dest / n).read_bytes(), n + " 与归档不同"
            )
    print(
        "对当前退步、提升、对 v1 退步、对历史退步",
        len(changes),
        len(lost(trial, current)),
        len(lost(v1, trial)),
        len(lost(frozen, trial)),
    )


if __name__ == "__main__":
    run(*map(Path, sys.argv[1:]))
