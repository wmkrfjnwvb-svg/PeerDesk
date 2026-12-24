#!/usr/bin/env python3
"""逐帧核对。默认要求相同呈现时间线，传输试验可按采集配对。另验原阶段指标及回落门槛。"""

import argparse
import csv
from decimal import Decimal, InvalidOperation
import gzip
from pathlib import Path
import sys

PSNR = "luma_psnr_db"
FIELDS = ("world_hash seed session screen source event at_us frame_id "
          "captured_source captured_us luma_psnr_db").split()


def events(path):
    opener = gzip.open if path.suffix == ".gz" else open
    with opener(path, "rt", newline="", encoding="utf-8") as stream:
        reader = csv.DictReader(stream, strict=True)
        if reader.fieldnames != FIELDS:
            raise ValueError(f"{path} 需要逐帧明细")
        session = None
        last = 0
        for row in reader:
            if None in row or None in row.values():
                raise ValueError(f"{path} 第 {reader.line_num} 行列数不符")
            key = tuple(row[k] for k in FIELDS[:4])
            kind, at = row["event"], int(row["at_us"])
            if session is None:
                if kind != "source":
                    raise ValueError(f"{path} 缺起始事件")
                session, last = key, 0
            if key != session or at < last:
                raise ValueError(f"{path} 会话边界或时间顺序错误")
            last = at
            value = row.pop(PSNR)
            if kind == "shown":
                db = Decimal(value)
                if not db.is_finite() or db < 0 or not 0 <= int(row["captured_us"]) <= at:
                    raise ValueError(f"{path} 采集时间或画质无效")
                yield row, db
            elif kind in ("source", "end") and value == "NA":
                if kind == "end":
                    session = None
                yield row, None
            else:
                raise ValueError(f"{path} 事件格式错误")
        if session is not None:
            raise ValueError(f"{path} 未结束")


def compare(before, after):
    same = better = worse = 0
    for (left, a), (right, b) in zip(events(before), events(after), strict=True):
        if left != right:
            raise ValueError(f"时间或身份不一致 {left} / {right}")
        if a is None:
            continue
        if b < a:
            worse += 1
            print(f"{left['world_hash']} 帧 {left['frame_id']} {a} → {b} dB")
        elif b > a:
            better += 1
        else:
            same += 1
    if same + better + worse == 0:
        raise ValueError("没有可比较的显示事件")
    print(f"同一时间线，提升 {better}，持平 {same}，下降 {worse}")
    return int(worse > 0)


def captures(path):
    """按实际占用显示时间的采集帧配对。到达恰好同刻时只保留最后一帧。"""
    timeline = []
    visible = {}
    pending = None
    for row, db in events(path):
        at = int(row["at_us"])
        if pending is not None:
            key, when, previous_db = pending
            if when < at:
                if key in visible:
                    raise ValueError(f"{path} 同一采集多次呈现，无法唯一配对 {key}")
                visible[key] = when, previous_db
            pending = None
        if db is None:
            timeline.append(row)
        else:
            # 提前呈现可能跨过一次源变化。匹配采集时的源，不用呈现时的源。
            key = (*[row[k] for k in FIELDS[:4]], int(row["captured_source"]),
                   int(row["captured_us"]))
            if key[-2] <= 0:
                raise ValueError(f"{path} 缺少有效采集源")
            pending = key, at, db
    return timeline, visible


def compare_captures(before, after):
    old_input, old = captures(before)
    new_input, new = captures(after)
    if old_input != new_input:
        raise ValueError("世界、会话或源变化时间线不匹配")
    common = old.keys() & new.keys()
    if not common:
        raise ValueError("没有可唯一配对的呈现帧")
    lost = old.keys() - new.keys()
    added = new.keys() - old.keys()
    earlier = later = lower = higher = 0
    for key, (at, db) in old.items():
        world, seed, session, screen, source, captured = key
        label = f"{world} seed={seed} session={session} screen={screen} source={source} captured_us={captured}"
        if key in lost:
            print(f"{label} 遗漏")
            continue
        when, quality = new[key]
        earlier += when < at
        later += when > at
        lower += quality < db
        higher += quality > db
        if quality < db or when > at:
            print(f"{label} 延迟变化 {when - at} µs，亮度 PSNR {db} → {quality} dB")
    print(f"同采集 {len(common)}，画质提升 {higher}，下降 {lower}，"
          f"提前 {earlier}，变晚 {later}，新增 {len(added)}，遗漏 {len(lost)}")
    return int(bool(lost or later or lower))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("before", type=Path)
    parser.add_argument("after", type=Path)
    parser.add_argument("--by-capture", action="store_true",
                        help="用于传输试验。按同一采集时刻与源配对，变晚、降质、遗漏均失败。另验阶段指标和回糊。")
    args = parser.parse_args()
    try:
        if args.by_capture:
            return compare_captures(args.before, args.after)
        return compare(args.before, args.after)
    except (OSError, EOFError, csv.Error, InvalidOperation, ValueError) as err:
        print(err, file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())
