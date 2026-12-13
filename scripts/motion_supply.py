"""只读核对 motion_metrics 的采集、开编和显示。不会向发送端回填源或显示信息。"""
import argparse
from collections import Counter
import csv
from pathlib import Path

KEY = ("template_hash", "seed", "mode", "source_fps", "target_fps")
TOTALS = ("duration_us", "captures", "starts", "encoded", "assembled", "decoded", "delivered")
RATES = (30, 60, 144, 240, 360)
TRANSPORT = ("key_pending", "in_flight", "pacer")
GATES = ("encoding", "unchanged", "cadence", *TRANSPORT)
REASONS = ("configured", "cpu_only", "fit_only", "both", "overlap", "unknown")
CHANGES = (*KEY, "captured_us", "last_frame", "encoded_us", "previous_cpu", "previous_fit",
           "cpu_fps", "fit_fps")
SECOND = 1_000_000


def require(condition, message):
    if not condition:
        raise ValueError(message)


def read(path):
    with path.open(newline="", encoding="utf-8") as f:
        reader = csv.DictReader(f, strict=True)
        names = reader.fieldnames
        require(names and len(names) == len(set(names)), f"{path} 表头缺失或重复")
        for row in reader:
            require(None not in row and None not in row.values(), f"{path} 第 {reader.line_num} 行列数")
            yield row


def write(path, rows, fields=None):
    with path.open("x", newline="", encoding="utf-8") as f:
        out = csv.DictWriter(f, fieldnames=fields or rows[0].keys(), lineterminator="\n")
        out.writeheader()
        out.writerows(rows)


def summary(path):
    rows = list(read(path))
    require(tuple(int(r["hz"]) for r in rows) == RATES, "显示采样不全或重复")
    key = {k: rows[0][k] for k in KEY}
    require(key["mode"] in ("legacy", "exact", "uniform"), "内容时钟")
    require(all(int(key[f]) in RATES for f in ("source_fps", "target_fps")), "源或发送帧率")
    require(all(r[k] == rows[0][k] for r in rows for k in (*KEY, *TOTALS)), "同一次发送的字段不一致")
    totals = {k: int(rows[0][k]) for k in TOTALS}
    require(0 <= totals["delivered"] <= totals["decoded"] <= totals["assembled"]
            <= totals["encoded"] <= totals["starts"] <= totals["captures"], "路径计数次序")
    return key, totals, rows


def read_frames(folder, totals):
    frames = {}
    shown = []
    previous = -1
    for row in read(folder / "frames.csv"):
        at, end = int(row["captured_us"]), int(row["encoded_us"])
        frame = int(row["frame_id"])
        require(previous <= at <= end <= totals["duration_us"] and at not in frames, f"帧 {frame} 编码时序")
        require(frame == len(frames) + 1, f"帧号 {frame} 不连续")
        frames[at] = row
        previous = end
        if row["shown_us"] != "NA":
            t = int(row["shown_us"])
            require(end <= t <= totals["duration_us"] and (not shown or shown[-1][0] <= t),
                    f"帧 {frame} 交付时序")
            shown.append((t, frame))
    require(len(frames) == totals["encoded"] and len(shown) == totals["delivered"], "完成或交付数")
    return frames, shown


def caps(row, key, tick):
    require(all(row[k] == key[k] for k in KEY), "分项上限来自不同回放")
    require(row["captured_us"] == tick["captured_us"], "上限与采集没有对齐")
    cpu, fit = int(row["cpu_fps"]), int(row["fit_fps"])
    require(0 < min(cpu, fit) == int(tick["effective_fps"]) <= max(cpu, fit) <= int(key["target_fps"]),
            "CPU、预算上限不符合当前有效值")
    require(row["transport_ready"] in ("true", "false"), "缺发送闸门状态")
    ready = row["transport_ready"] == "true"
    gate = tick["decision"]
    if gate in ("start", *TRANSPORT):
        require(ready == (gate == "start"), "发送闸门与实际放行矛盾")
    return cpu, fit, ready


def due(elapsed, fps):
    # 对照旧调节器的取整次序。只核对 frame-v1 采集现场，不推进假想发送历史。
    return elapsed >= (SECOND // fps) * 9 // 10


def explain_cadence(tick, last, target, limits):
    at = int(tick["captured_us"])
    require(last is not None and int(last["encoded_us"]) <= at, "节拍阻塞时上一帧尚未发布")
    elapsed = at - int(last["captured_us"])
    require(not due(elapsed, int(tick["effective_fps"])), "无法复原节拍阻塞")
    if not due(elapsed, target):
        return "configured"
    if limits is None:
        return "unknown"
    cpu, fit, ready = limits
    if not ready:
        return "overlap"
    if due(elapsed, fit):
        return "cpu_only"
    return "fit_only" if due(elapsed, cpu) else "both"


def capture_ticks(folder, key, totals):
    ticks = list(read(folder / "captures.csv"))
    require(0 < len(ticks) == totals["captures"], "采集数")
    source, target = int(key["source_fps"]), int(key["target_fps"])
    stride = 720 // source if key["mode"] == "uniform" else 1

    def instant(i):
        return i * (SECOND // source) if key["mode"] == "legacy" else i * SECOND // source

    require(instant(len(ticks)) == totals["duration_us"], "采集截止时刻")
    path = folder / "limits.csv"
    rows = list(read(path)) if path.exists() else None
    if rows is not None:
        require(len(rows) == len(ticks), "分项上限不全")
    for i, tick in enumerate(ticks):
        at = int(tick["captured_us"])
        require((at, int(tick["video_frame"])) == (instant(i), 1 + i * stride), "采集或动作时钟")
        gate, rate = tick["decision"], int(tick["effective_fps"])
        require(gate in (*GATES, "start") and 0 < rate <= target, f"{at} 闸门或上限")
        limits = None if rows is None else caps(rows[i], key, tick)
        yield tick, at, rate, gate, limits


def check_gate(gate, last, at, rate):
    # 同刻先发布再采集。无输出任务没有逐帧时间，不从缺失记录反推空闲。
    if last and int(last["encoded_us"]) > at:
        require(gate == "encoding", f"{at} 编码忙时不应再问发送闸门")
    if gate not in ("encoding", "unchanged", "cadence") and last:
        require(due(at - int(last["captured_us"]), rate), f"{at} 尚未到开编时刻")


def inspect_ticks(folder, key, totals, frames):
    target = int(key["target_fps"])
    counts, changes = Counter(), []
    previous = target, target
    last = None
    limits = None
    last_block = "NA"
    for tick, at, rate, gate, limits in capture_ticks(folder, key, totals):
        check_gate(gate, last, at, rate)
        counts[gate] += 1
        if gate in TRANSPORT:
            last_block = at
        counts["reduced"] += rate < target
        if limits:
            cpu, fit, _ = limits
            counts["cpu_below"] += cpu < target
            counts["fit_below"] += fit < target
            if previous != (cpu, fit):
                require(last and int(last["encoded_us"]) <= at, "换档前没有完成帧")
                changes.append(dict(zip(CHANGES, (*key.values(), at, last["frame_id"],
                                                  last["encoded_us"], *previous, cpu, fit), strict=True)))
                previous = cpu, fit
        if gate == "cadence":
            counts[explain_cadence(tick, last, target, limits)] += 1
        output = tick["has_output"]
        require(output in (("true", "false") if gate == "start" else ("NA",)), f"{at} 缺开编状态")
        if counts["pending_output"]:
            require(gate == "encoding", f"{at} 前一帧未发布却又空闲")
        if at in frames:
            require(output == "true", f"{at} 未开编却有成帧")
            last = frames[at]
            if "fps_cap" in last:
                require(int(last["fps_cap"]) == rate, "预算采用了不同的帧率")
        elif output == "true":
            counts["pending_output"] += 1
        elif output == "false":
            counts["no_output"] += 1
    require(counts["start"] == totals["starts"] ==
            len(frames) + counts["pending_output"] + counts["no_output"], "开编数与成帧路径不符")
    counts["adaptive"] = counts["cadence"] - counts["configured"]
    fields = (*GATES, "pending_output", "no_output", "reduced", "cpu_below", "fit_below",
              "adaptive", *REASONS)
    result = {k: counts[k] for k in fields}
    if limits is None:
        result.update(cpu_below="NA", fit_below="NA")
    result["last_transport_gate_us"] = last_block
    return result, changes


def completed(frames):
    # 只看窗口内有输出且已发布的任务。服务时间来自模型，墙钟耗时另存在 wall.csv。
    service, payload, budget, over = 0, 0, 0, 0
    for row in frames.values():
        service += int(row["encoded_us"]) - int(row["captured_us"])
        size, allowance = int(row["payload_bytes"]), int(row["budget_bytes"])
        require(size > 0 and allowance >= 0, "载荷或预算字节数")
        payload += size
        budget += allowance
        over += size > allowance
    return dict(service_us=service, payload_bytes=payload, budget_bytes=budget, over_budget=over)


def panel(key, row, shown):
    hz, duration = int(row["hz"]), int(row["duration_us"])
    ticks = (duration * hz + SECOND - 1) // SECOND
    # 每幅图归入首次不早于交付时刻的刷新拍。覆盖同拍旧图，末拍后单独计数。
    slots, cutoff = {}, 0
    for at, frame in shown:
        i = (at * hz + SECOND - 1) // SECOND
        if i >= ticks:
            cutoff += 1
        else:
            slots[i] = frame
    picks = [(hz, i * SECOND // hz, frame) for i, frame in slots.items()]
    sampled = len(picks)
    require(sampled == int(row["sampled"]), f"{hz} Hz 更新数")
    blank = min(slots, default=ticks)
    return dict(key, hz=hz, ticks=ticks, blank=blank, repeated=ticks - blank - sampled,
                delivered=len(shown), sampled=sampled, superseded=len(shown) - sampled - cutoff,
                cutoff=cutoff), picks


def analyze(path):
    key, totals, rows = summary(path)
    folder = path.with_suffix("")
    frames, shown = read_frames(folder, totals)
    counts, changes = inspect_ticks(folder, key, totals, frames)
    panels, expected = [], []
    for row in rows:
        report, picks = panel(key, row, shown)
        panels.append(report)
        expected.extend(picks)
    actual = [(int(r["hz"]), int(r["sampled_us"]), int(r["frame_id"]))
              for r in read(folder / "samples.csv")]
    require(actual == expected, "显示入选帧或时间不符")
    return dict(key, **totals, **counts, **completed(frames)), panels, changes


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, required=True, help="新目录")
    parser.add_argument("runs", nargs="+", type=Path, help="每个汇总 CSV 旁须有同名明细目录")
    args = parser.parse_args()
    senders, panels, changes = {}, [], []
    try:
        for path in sorted(args.runs):
            sender, display, transitions = analyze(path)
            identity = tuple(sender[k] for k in KEY)
            require(identity not in senders, "重复回放")
            senders[identity] = sender
            panels.extend(display)
            changes.extend(transitions)
        args.out.mkdir()
        write(args.out / "sender.csv", list(senders.values()))
        write(args.out / "panel.csv", panels)
        write(args.out / "changes.csv", changes, CHANGES)
    except (OSError, KeyError, ValueError, csv.Error) as error:
        parser.error(f"核对 {path} 失败，{error}")


if __name__ == "__main__":
    main()
