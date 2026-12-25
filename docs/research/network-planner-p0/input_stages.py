"""按实际解码帧号和视频序号拆解单会话回调日志。只接受无重传的单片对照。"""
import argparse
import csv
from math import ceil
from pathlib import Path


def read(path):
    events, frames, packets, reads, samples = {}, {}, {}, {}, []
    pauses, relay = [], []
    acquisition = {}
    reports, results = [], []
    # 单会话只有一个编码线程、一个解码线程。媒体库不知道视频帧号，
    # 内层时间点只能归到该线程当前正在处理的唯一帧。
    workers = {}
    inner = {"soft_us": "encode", "convert": "encode", "h264": "decode", "nv12": "decode"}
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
            ts, label, ident, value, cpu, *usage = data.split(",")
            at, v = int(ts), int(value)
            if label == "watch":
                pauses.append((at - v, at, int(ident) if ident else None))
            elif label == "relay":
                relay.append((at, v))
            elif label == "receive":
                if v in packets:
                    raise ValueError(f"{path}: 重复接收视频序号 {v}")
                packets[v] = at
            elif label in ("read_start", "read"):
                op = int(ident)
                points = acquisition.setdefault(op, {})
                if label in points or len(usage) not in (0, 5):
                    raise ValueError(f"{path}: 操作 {ident} 取图点重复或计数不完整")
                points[label] = at
                if cpu:
                    points[label + "_cpu"] = int(cpu)
                if usage:
                    points[label + "_usage"] = tuple(map(int, usage))
                if label == "read":
                    reads[op] = at
            else:
                if label in inner:
                    if inner[label] not in workers:
                        raise ValueError(f"{path}: 没有进行中的任务 {label}")
                    ident = workers[inner[label]]
                elif label in ("encode_start", "decode_start"):
                    worker = label.split("_")[0]
                    if worker in workers:
                        raise ValueError(f"{path}: 同时有多个 {worker} 任务")
                    workers[worker] = ident
                elif label in ("encode_end", "decode_end"):
                    if workers.pop(label.split("_")[0], None) != ident:
                        raise ValueError(f"{path}: 任务帧号不符 {label} {ident}")
                f = events.setdefault(int(ident), {})
                if label in f:
                    raise ValueError(f"{path}: 帧 {ident} 重复阶段 {label}，请核对分片和重传")
                f[label] = at
                if usage:
                    if len(usage) != 5:
                        raise ValueError(f"{path}: 线程采样不完整")
                    f[label + "_usage"] = tuple(map(int, usage))
                if label == "soft_us":
                    f["compute"] = v
                if label == "encode_end" and v:
                    f["payload_hash"] = f"{v:016x}"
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
        parts = {}
        if "convert" in f:
            parts["convert"] = f["convert"] - f["encode_start"]
            if not 0 <= parts["convert"] <= stages["encode"]:
                raise ValueError(f"{path}: 转换计时超出编码范围")
        if "h264" in f or "nv12" in f:
            if not ("h264" in f and "nv12" in f
                    and f["decode_start"] <= f["h264"] <= f["nv12"] <= f["decode_end"]):
                raise ValueError(f"{path}: 软件解码阶段缺失或乱序")
            parts["h264"] = f["h264"] - f["decode_start"]
            parts["nv12"] = f["nv12"] - f["h264"]
            parts["rest"] = f["decode_end"] - f["nv12"]
        if "compute" in f:
            parts["soft"] = f["compute"]
        if "payload_hash" in f:
            parts["payload_hash"] = f["payload_hash"]
        samples_for_read = acquisition[op]
        if "read_start" in samples_for_read:
            if not start - 2 <= samples_for_read["read_start"] <= reads[op]:
                raise ValueError(f"{path}: 同步取图时间顺序错误 {op}")
            if "read_start_cpu" in samples_for_read and "read_cpu" in samples_for_read:
                parts["read_cpu"] = samples_for_read["read_cpu"] - samples_for_read["read_start_cpu"]
        for name, begin, end in (("read", "read_start", "read"),
                                 ("encode", "encode_start", "encode_end"),
                                 ("decode", "decode_start", "decode_end"),
                                 ("h264", "decode_start", "h264"),
                                 ("nv12", "h264", "nv12")):
            task = samples_for_read if name == "read" else f
            before, after = task.get(begin + "_usage"), task.get(end + "_usage")
            if before and after:
                parts[name + "_cpu_in"] = before[0]
                parts[name + "_cpu_out"] = after[0]
                for field, a, b in zip(("minor", "major", "voluntary", "forced"), before[1:], after[1:]):
                    if b < a:
                        raise ValueError(f"{path}: 线程计数回退 {name} {field}")
                    parts[name + "_" + field] = b - a
        yield dict(run=path.stem, op=op, frame=frame, seq=f["seq"], offset=at, up=up,
                   app=app, pickup=pickup, **stages, post=post, total=total,
                   watch_gap=gap, steal_ticks=lost, relay_late=late, psnr=row[-1], **parts)


def summary(rows):
    for k in ("read", "read_cpu", "read_minor", "plan", "encode_queue", "encode", "encode_cpu", "return_to_host",
              "packetize", "pace", "transport", "assemble", "decode_queue", "decode",
              "decode_cpu", "handoff", "post", "total", "convert", "soft", "h264", "nv12", "rest",
              "encode_minor", "decode_minor", "nv12_minor"):
        xs = sorted(row[k] for row in rows if row.get(k) is not None)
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
        fields = dict.fromkeys(k for row in rows for k in row)
        writer = csv.DictWriter(f, fields, lineterminator="\n")
        writer.writeheader()
        writer.writerows(rows)
