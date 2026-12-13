"""离线检查 H.264 实显画面首达 36 dB 后是否保持。原有首图、停手、运动门槛另验。"""
import argparse
from bisect import bisect_right
import csv
from dataclasses import dataclass
from itertools import pairwise
import math
from pathlib import Path
import sys

KEY = ("world_hash", "seed", "session", "screen", "source")
FRAME = ("frame_id", "captured_source", "captured_us", "luma_psnr_db")
DROP_FIELDS = (*KEY, "drop_us", "drop_frame_id", "min_db", "observed_us",
               "recovery_us", "recovery_frame_id", "cut_by")
INVALID = ("stale", "wrong_source")


@dataclass(frozen=True)
class Event:
    key: tuple
    kind: str
    at: int
    frame: int | None = None
    captured: int | None = None
    when: int | None = None
    db: float | None = None


def number(value):
    if not value.isascii() or not value.isdecimal():
        raise ValueError(f"需要非负整数，收到 {value!r}")
    return int(value)


def parse(row):
    if None in row or None in row.values():
        raise ValueError("列数不符")
    world, seed, session, screen, source = (row[k] for k in KEY)
    if any(v in ("", "NA") for v in (world, session, screen)):
        raise ValueError("缺少世界、会话或屏幕标识")
    key = world, number(seed), session, screen, number(source)
    kind, at = row["event"], number(row["at_us"])
    if kind in ("source", "end"):
        return Event(key, kind, at)
    if kind != "shown":
        raise ValueError(f"未知事件 {kind!r}")
    frame, captured, when = (number(row[k]) for k in FRAME[:-1])
    try:
        db = float(row["luma_psnr_db"])
    except ValueError as error:
        raise ValueError("亮度 PSNR 缺失或格式错误") from error
    if when > at or not math.isfinite(db) or db < 0:
        raise ValueError("无效的采集时间或亮度 PSNR")
    return Event(key, kind, at, frame, captured, when, db)


def windows(reader):
    header = reader.fieldnames or []
    if len(set(header)) != len(header) or not set((*KEY, *FRAME, "event", "at_us")) <= set(header):
        raise ValueError("列名缺失或重复")
    start = None
    shown = []
    for row in reader:
        event = parse(row)
        if start is None:
            if event.kind != "source":
                raise ValueError("每个窗口必须从源画面开始")
            start = event
            continue
        if event.at < (shown[-1] if shown else start).at or event.key[:2] != start.key[:2]:
            raise ValueError("时钟倒退或窗口内更换了世界或种子")
        if event.kind == "shown":
            shown.append(event)
            continue
        if event.kind == "end" and event.key != start.key:
            raise ValueError("结束事件与当前源不匹配")
        # 同刻只取真正占用 [显示, 下一事件) 区间的最后一帧。
        visible = [f for f, nxt in pairwise([*shown, event]) if f.at < nxt.at]
        yield start, visible, event
        start = event if event.kind == "source" else None
        shown = []
    if start is not None:
        raise ValueError("缺少结束事件，不能推算窗口末尾")


def classify(frame, key, starts, latest):
    # 在途帧只能代表采集时存在的源版本。换屏和断连均会清空版本表。
    version = frame.captured
    if frame.key != key or not version or version != bisect_right(starts, frame.when):
        return "wrong_source"
    if version < latest:
        return "stale"
    if version < len(starts):
        return "in_flight"
    return "clear" if frame.db >= 36 else "low"


def regressions(views, stop):
    low = []
    for f, state in [*views, (stop, stop.kind)]:
        if state == "low":
            low.append(f)
        elif low:
            # 只有同源清晰帧才能给出恢复时刻。其余边界只结算已经观测到的时长。
            first = low[0]
            recovered = state == "clear"
            yield dict(zip(KEY, first.key), drop_us=first.at, drop_frame_id=first.frame,
                       min_db=min(v.db for v in low), observed_us=f.at - first.at,
                       recovery_us=f.at if recovered else None,
                       recovery_frame_id=f.frame if recovered else None,
                       cut_by=None if recovered else state)
            low = []


def summarize(start, views, stop, state, more):
    clear = next((f.at for f, kind in views if kind == "clear"), None)
    after = [] if clear is None else [(f, kind) for f, kind in views if f.at >= clear]
    valid = [f for f, kind in after if kind in ("clear", "low")]
    sharp = next((f.at for f in valid if f.db >= 38), None)
    failures = {kind for _, kind in views if kind in INVALID}
    # 连续变化时不要求每一代均已追上。切屏、断开和窗口结束分别结算。
    if not more and clear is None:
        if state == "in_flight":
            state = "stale"
        failures.add("never36" if state == "low" else state)
    drops = list(regressions(after, stop))
    durations = [d["observed_us"] for d in drops]
    if drops:
        failures.add("drop")
    row = dict(zip(KEY, start.key), start_us=start.at, end_us=stop.at,
               first36_us=clear, first38_us=sharp,
               min_db=min((f.db for f in valid), default=None),
               low_us=sum(durations) if after else None,
               longest_low_us=max(durations, default=0) if after else None,
               end_db=views[-1][0].db if state in ("clear", "low") else None,
               end_state=state, drops=len(drops), failures="|".join(sorted(failures)) or None)
    return row, drops


def response(rows, arrivals, end):
    # 源版本递增。显示了版本 N 就覆盖到第 N 次变化，早采集晚到达的帧不能提前结算。
    for row, at in zip(rows, arrivals, strict=True):
        start = row["start_us"]
        row.update(covered_us=at, wait_us=None if at is None else at - start,
                   pending_us=end - start if at is None else None)
    # 首图有独立时钟。未送达的变化只记录观测下界，不能计成零延迟。
    waits = sorted(row["wait_us"] for row in rows[1:] if row["wait_us"] is not None)
    missing = [row["pending_us"] for row in rows[1:] if row["pending_us"] is not None]

    def percentile(p):
        return waits[(p * len(waits) - 1) // 100] if waits else None

    return dict({k: rows[0][k] for k in KEY[:-1]}, changes=len(rows) - 1,
                delivered=len(waits), pending=len(missing), p95_us=percentile(95),
                p99_us=percentile(99), max_us=percentile(100),
                longest_pending_us=max(missing, default=None))


def evaluate(reader):
    summary, drops, starts = [], [], []
    responses, arrivals = [], []
    latest = 0
    for start, shown, stop in windows(reader):
        starts.append(start.at)
        if start.key[-1] != len(starts):
            raise ValueError("源版本须从 1 连续递增")
        state = "in_flight" if latest else "no_picture"
        views = []
        for f in shown:
            state = classify(f, start.key, starts, latest)
            views.append((f, state))
            if state not in INVALID:
                arrivals.extend([f.at] * (f.captured - latest))
                latest = f.captured
        more = stop.kind == "source" and stop.key[:-1] == start.key[:-1]
        row, events = summarize(start, views, stop, state, more)
        summary.append(row)
        drops.extend(events)
        if not more:
            arrivals.extend([None] * (len(starts) - latest))
            responses.append(response(summary[-len(starts):], arrivals, stop.at))
            starts, arrivals, latest = [], [], 0
    if not summary:
        raise ValueError("没有源画面")
    return summary, drops, responses


def write(path, header, rows):
    with path.open("x", newline="", encoding="utf-8") as stream:
        writer = csv.DictWriter(stream, fieldnames=header)
        writer.writeheader()
        for row in rows:
            writer.writerow({k: "NA" if v is None else v for k, v in row.items()})


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("frames", type=Path)
    parser.add_argument("out", type=Path, help="新建的报告目录")
    args = parser.parse_args()
    try:
        with args.frames.open(newline="", encoding="utf-8") as stream:
            reader = csv.DictReader(stream, strict=True)
            try:
                summary, drops, responses = evaluate(reader)
            except (ValueError, csv.Error) as error:
                raise ValueError(f"第 {reader.line_num} 行附近，{error}") from error
        args.out.mkdir(parents=True)
        write(args.out / "summary.csv", summary[0].keys(), summary)
        write(args.out / "drops.csv", DROP_FIELDS, drops)
        write(args.out / "responses.csv", responses[0].keys(), responses)
    except (OSError, ValueError) as error:
        print(error, file=sys.stderr)
        return 2
    failed = sum(row["failures"] is not None for row in summary)
    print(f"{len(summary)} 个源画面，{len(drops)} 次回落，{failed} 个源画面未通过")
    return int(failed > 0)


if __name__ == "__main__":
    sys.exit(main())
