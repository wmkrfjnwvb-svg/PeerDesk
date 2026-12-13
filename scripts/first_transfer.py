"""独立核对首个未撤销的首图交网、首次收齐与实际显示时钟。"""
import argparse
import csv
from hashlib import sha256
from pathlib import Path
import re
import sys

from first_freshness import inspect
from service_replay import read


def transfer(frames, pacing, debug):
    ids = [int(f["frame_id"]) for f in frames]
    if ids != sorted(set(ids)):
        raise ValueError("发布帧号重复或倒退")
    first = next((f for f in frames if f["verdict"] != "superseded"), None)
    last = int(first["frame_id"]) if first else None
    sent = [r for r in pacing if r["frame"] != "NA"
            and (last is None or int(r["frame"]) <= last)]
    counted = [f for f in frames if last is None or int(f["frame_id"]) <= last]
    # 调试增量属于整个接收端。即使未实显，也不能将后续的组装事件指认为某帧。
    assembled = next((int(r["at_us"]) for r in debug if r["event"] == "receive"
                      and re.search(r"\bassembled=[1-9]", r["detail"])), "NA")
    signature = sha256(str([list(r.values()) for r in sent]).encode()).hexdigest()
    return dict(target=last if first else "NA",
                last_send_us=first["last_send_us"] if first else "NA",
                assembled_us=assembled, send_sha256=signature,
                wire_bytes=sum(int(r["wire_bytes"]) for r in sent),
                drops=sum(int(f["queue_dropped"]) for f in counted),
                link_loss=sum(int(f["link_lost"]) for f in counted))


def observe(folder):
    tx = transfer(*(read(folder, file) for file in ("frames", "pacing", "debug")))
    return {**inspect(folder), **tx}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folders", nargs="+", type=Path)
    writer = None
    for folder in parser.parse_args().folders:
        row = observe(folder)
        if writer is None:
            writer = csv.DictWriter(sys.stdout, fieldnames=row, lineterminator="\n")
            writer.writeheader()
        writer.writerow(row)


if __name__ == "__main__":
    main()
