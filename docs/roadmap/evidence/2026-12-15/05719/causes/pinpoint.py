"""从同一世界的函数轨迹核对两个不同的问题。所有时间单位均为仿真微秒。"""

import csv
import re
import sys
from pathlib import Path

from causes import HERE, Trace, read, require, save, waits

CHANGE = 8_866_578
WORLD = "c2f111ab04790e8f"


def window(folder, start, end):
    with (folder / "network.csv").open(newline="", encoding="utf-8") as stream:
        rows = csv.reader(stream)
        fields = next(rows)
        for values in rows:
            at = int(values[2])
            if at > end:
                break
            if at >= start:
                row = dict(zip(fields, values, strict=True))
                require(row["trace_id"] == WORLD, "世界不匹配")
                yield row


def one(rows, **keys):
    (item,) = [r for r in rows if all(str(r[k]) == str(v) for k, v in keys.items())]
    return item


def number(row, field):
    return int(re.search(rf"\b{field}(?:=|: )(\d+)", row["detail"])[1])


def archive(dest, name, data):
    path = dest / name
    save(path, data)
    expected = HERE / name
    if expected.is_file():
        require(expected.read_bytes() == path.read_bytes(), f"{name} 与归档不同")


def frame_budget(row, interval):
    link, fps = int(row["link_bps"]), int(row["fps_cap"])
    raw = (
        link // 8 // fps
        if interval <= 1_000_000 // fps
        else link * interval // 8_000_000
    )
    fec = raw * 1000 // (1000 + int(row["extra_fec_permille"]))
    safe = fec * int(row["safety_permille"]) // 1000
    return safe * max(12_500, 50_000 - int(row["queue_delay_us"])) // 50_000


def budget(folder, case):
    frames = read(folder / "frames.csv")
    rows = list(window(folder, 24_567_268, 24_699_753))
    control = one(rows, function="framecc.result", frame_id=392, feedback_seq=536)
    calls = [
        dict(r, method=r["function"].split("::")[-1])
        for r in rows
        if "::" in r["function"]
    ]
    jobs = [
        dict(s.split("=", 1) for s in line.split() if "=" in s)
        for line in (folder / "encode.log").read_text().splitlines()
    ]
    for frame in range(395, 399):
        r = one(frames, frame_id=frame)
        at = r["captured_us"]
        job = one(jobs, at_us=at, frame_id=frame)
        plan = one(rows, function="encoder.budget", frame_id=frame)
        choose = one(calls, method="choose", at_us=at, phase="enter")
        commit = one(
            (c for c in calls if "/qp.rs:" in c["function"]),
            method="on_frame",
            at_us=at,
            phase="enter",
        )
        stale = one(calls, method="rate_stale", at_us=at, phase="exit")
        target = frame_budget(r, int(r["interval_us"]))
        fixed = frame_budget(r, int(r["encoder_interval_us"]))
        require(
            number(control, "target_bps")
            == number(plan, "link_bps")
            == int(r["link_bps"]),
            "预算来源改变",
        )
        require(
            stale["detail"] == "return=false" and r["rate_evidence"] == "current",
            "时效性改变",
        )
        require(
            target == int(job["target"]) == number(choose, "target"), "变化帧预算不符"
        )
        require(
            fixed == int(r["encoder_budget_bytes"])
            and fixed * 8 * int(r["fps_cap"]) == int(job["bps"]),
            "码率预算不符",
        )
        require(
            number(commit, "bytes") == int(job["final_bytes"])
            and number(commit, "qp") == int(job["selected"]),
            "编码回写不符",
        )
        yield {
            "case": case,
            "frame": frame,
            "at_us": at,
            "rate_age_us": r["rate_age_us"],
            "queue_us": r["queue_delay_us"],
            "link_bps": r["link_bps"],
            "interval_us": r["interval_us"],
            "frame_budget": target,
            "fixed_budget": fixed,
            "choose_step": choose["step"],
            "qp": job["selected"],
            "commit_step": commit["step"],
            "encoded_bytes": job["final_bytes"],
            "payload": r["payload_bytes"],
        }


def check_qp(data):
    for case, expected in (("normal", 24), ("cap", 25)):
        prev = one(data, case=case, frame=395)
        now = one(data, case=case, frame=396)
        size, qp = int(prev["encoded_bytes"]), int(prev["qp"])
        require((size, qp) == (46267, 23), "变化前两边的编码历史不同")
        while size > now["frame_budget"]:
            size = size * 1000 // 1104
            qp += 1
        require(qp == int(now["qp"]) == expected, "跨越的 QP 台阶不同")
    for frame in range(395, 399):
        a, b = (one(data, case=c, frame=frame) for c in ("normal", "cap"))
        for key in ("at_us", "rate_age_us", "queue_us", "interval_us"):
            require(a[key] == b[key], f"{frame} {key} 分叉")


def repair_trace(folder):
    rows = list(window(folder, CHANGE, 9_107_229))
    held = {
        r["call_id"]
        for r in rows
        if r["function"].endswith("::waits") and int(r["at_us"]) <= 9_052_319
    }
    chosen = []
    for r in rows:
        name = r["function"]
        media, fb = r["media_seq"], r["feedback_seq"]
        packet = name in (
            "sim.draw",
            "link.forward",
            "sim.schedule",
            "history.resolve",
        ) and media in ("1050", "1051", "1052", "1061", "1065")
        feedback = (
            name in ("sim.draw", "repair.budget")
            and media == "NA"
            and fb in ("186", "187", "188", "189", "191")
        )
        repair = name in ("repair.decision", "flight.settle") and r["frame_id"] == "152"
        deliver = (
            name.endswith("::deliver")
            and "transport.rs" in name
            and r["phase"] == "enter"
        )
        released = media == "1065" and (
            name in ("receiver.reassembly", "display") or deliver
        )
        reference = r["parent_id"] in held or r["call_id"] in held
        if packet or feedback or repair or released or reference:
            chosen.append(
                {k: v for k, v in r.items() if k not in ("elapsed_ns", "trace_id")}
            )
    return chosen


def replay(folder, case, evidence):
    trace = Trace(folder, 11)
    delays = waits(trace)
    ((delay, _, shown),) = [d for d in delays if d[1] == CHANGE]
    last = one(trace.frames, frame_id=shown)
    seq = {"rtx1061": "1061", "data1050": "1050", "parity1051": "1051"}.get(case)
    fb = one(trace.feedback, seq=188)
    restored = (
        trace.arrive[seq] if seq else fb["processed_us"] if case == "fb188" else "NA"
    )
    result = {
        "case": case,
        "restored_us": restored,
        "change_us": CHANGE,
        "trigger": last["trigger_frame"],
        "shown": shown,
        "shown_us": last["shown_us"],
        "wait_us": delay,
        "max_us": delays[-1][0],
        "max_change_us": delays[-1][1],
    }
    if case == "fb188":
        decision = one(
            window(folder, int(restored), int(restored)),
            function="repair.decision",
            frame_id=152,
            feedback_seq=188,
        )
        evidence.append(
            {k: v for k, v in decision.items() if k not in ("elapsed_ns", "trace_id")}
        )
        require(
            "reason: TooEarly" in decision["detail"] and fb["scheduled"] == "",
            "反馈 188 改变了重传决定",
        )
        require(int(restored) - 8_967_271 < number(decision, "wait_us"), "重试已经到期")
    if seq:
        require(restored == int(last["shown_us"]), "恢复的数据报没有触发显示")
    return result


def run(normal, cap, experiment, dest):
    dest.mkdir()
    cases = ["unchanged", "fb188", "rtx1061", "data1050", "parity1051"]
    evidence = []
    results = [replay(experiment / c, c, evidence) for c in cases]
    require(
        [r["wait_us"] for r in results] == [185741, 185741, 131401, 25392, 27429],
        "等待归因不符",
    )
    archive(dest, "fb188.csv", evidence)
    archive(dest, "loss.csv", results)
    archive(dest, "repair.csv", repair_trace(normal))
    data = list(budget(normal, "normal")) + list(budget(cap, "cap"))
    check_qp(data)
    archive(dest, "qp.csv", data)


if __name__ == "__main__":
    run(*map(Path, sys.argv[1:]))
