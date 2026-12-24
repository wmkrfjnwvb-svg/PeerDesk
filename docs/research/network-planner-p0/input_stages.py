"""按实际解码帧号和视频序号拆解单会话回调日志。只接受无重传的单片对照。"""
import argparse
import csv
from math import ceil
from pathlib import Path


def read(path):
    events, frames, packets, reads, samples = {}, {}, {}, {}, []
    pauses, relay = [], []
    reports, results = [], []
    for line in path.read_text(encoding="utf-8").splitlines():
        key, _, data = line.partition("=")
        if line.startswith("test result:"):
            results.append(line)
        elif key == "rtt_us":
            reports.append(dict(pair.split("=") for pair in line.split()))
        elif key == "mapping":
            op, frame = map(int, data.split(","))
            if op in frames or frame in frames.values():
                raise ValueError(f"{path}: 操作或帧号重复 {op}, {frame}")
            frames[op] = frame
        elif key == "sample":
            samples.append(data.split(","))
        elif key == "point":
            ts, label, ident, value, cpu = data.split(",")
            at, v = int(ts), int(value)
            if label == "watch":
                pauses.append((at - v, at, int(ident) if ident else None))
            elif label == "relay":
                relay.append((at, v))
            elif label == "receive":
                if v in packets:
                    raise ValueError(f"{path}: 重复接收视频序号 {v}")
                packets[v] = at
            elif label == "read":
                if int(ident) in reads:
                    raise ValueError(f"{path}: 操作 {ident} 多次取图")
                reads[int(ident)] = at
            else:
                f = events.setdefault(int(ident), {})
                if label in f:
                    raise ValueError(f"{path}: 帧 {ident} 重复阶段 {label}，请核对分片和重传")
                f[label] = at
                if label == "submit":
                    f["seq"] = v
                if cpu:
                    f[label + "_cpu"] = int(cpu)
    if (len(results) != 1 or not results[0].startswith("test result: ok. 1 passed;")
            or len(reports) != 1 or reports[0]["expired"] != "0" or reports[0]["bad"] != "0"):
        raise ValueError(f"{path}: 需要一次单独运行、完整通过且无过期或坏帧的会话")
    expected = list(range(1, 73))
    if [int(row[0]) for row in samples] != expected or sorted(frames) != expected:
        raise ValueError(f"{path}: 操作不完整")
    submitted = set()
    for row in samples:
        op, at, up, app, pickup, post, total = map(int, row[:-1])
        frame = frames[op]
        f = events[frame]
        if f["seq"] in submitted:
            raise ValueError(f"{path}: 视频序号重复 {f['seq']}")
        submitted.add(f["seq"])
        # 起点、分段分别取整到微秒。由终点反推，累计误差不超过 2 µs。
        start = at + total - post
        boundaries = [
            start, reads[op], f["dispatched"], f["encode_start"], f["encode_end"],
            f["encoded_rx"], f["packed"], f["submit"], packets[f["seq"]],
            f["assembled"], f["decode_start"], f["decode_end"], f["handoff"], at + total,
        ]
        names = ("read plan encode_queue encode return_to_host packetize pace "
                 "transport assemble decode_queue decode handoff deliver").split()
        stages = {k: b - a for k, a, b in zip(names, boundaries, boundaries[1:])}
        if (not 0 <= total - up - app - pickup - post <= 3
                or min(stages.values()) < -2 or sum(stages.values()) != post):
            raise ValueError(f"{path}: 操作 {op} 时钟不符 {stages}")
        # 并列证据，不从等待中扣除，不假设 QUIC 中继的任意密文包是这幅画面。
        gaps = [(b - a, lost) for a, b, lost in pauses if b > start and a < at + total]
        gap, lost = max(gaps, default=(0, None), key=lambda t: t[0])
        late = max((v for t, v in relay if f["submit"] <= t <= packets[f["seq"]]), default=0)
        for work in ("encode", "decode"):
            if work + "_end_cpu" in f:
                stages[work + "_cpu"] = f[work + "_end_cpu"] - f[work + "_start_cpu"]
            else:
                stages[work + "_cpu"] = None
        yield dict(run=path.stem, op=op, frame=frame, seq=f["seq"], offset=at, up=up,
                   app=app, pickup=pickup, **stages, post=post, total=total,
                   watch_gap=gap, steal_ticks=lost, relay_late=late, psnr=row[-1])


def summary(rows):
    for k in ("read", "plan", "encode_queue", "encode", "encode_cpu", "return_to_host",
              "packetize", "pace", "transport", "assemble", "decode_queue", "decode",
              "decode_cpu", "handoff", "post", "total"):
        xs = sorted(row[k] for row in rows if row[k] is not None)
        if xs:
            print(k, *[xs[ceil(len(xs)*q)-1] for q in (.5, .95, 1)])


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("out", type=Path)
    parser.add_argument("logs", type=Path, nargs="+")
    args = parser.parse_args()
    if len({log.stem for log in args.logs}) != len(args.logs):
        parser.error("各次运行的日志文件名须不同")
    rows = [row for log in args.logs for row in read(log)]
    summary(rows)
    with args.out.open("w", encoding="utf-8", newline="") as f:
        writer = csv.DictWriter(f, rows[0], lineterminator="\n")
        writer.writeheader()
        writer.writerows(rows)
