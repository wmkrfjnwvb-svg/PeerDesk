#!/usr/bin/env python3
"""显示算法对照。逐次呈现只允许 PSNR 改变，另验原阶段指标及回落门槛。"""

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


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("before", type=Path)
    parser.add_argument("after", type=Path)
    args = parser.parse_args()
    try:
        return compare(args.before, args.after)
    except (OSError, EOFError, csv.Error, InvalidOperation, ValueError) as err:
        print(err, file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())
