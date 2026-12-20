"""Sanitize controller records, then replay the local clock offline. Python 3.10+."""
import argparse
from collections import Counter
import csv
import gzip
import hashlib
import itertools
import json
import lzma
from math import ceil
from pathlib import Path
import re
import struct
import tarfile
from typing import NamedTuple
import zlib


class Event(NamedTuple):
    at_us: int
    frame: int
    handed: int
    decode_us: int
    present_us: int
    first_ago_us: int


def require(ok, message):
    if not ok:
        raise ValueError(message)


class Reader:
    """Read length-bounded PDSR v1 records, skipping all private sections."""
    def __init__(self, data):
        self.data = data
        self.pos = 0

    def __bool__(self):
        return self.pos < len(self.data)

    def take(self, n):
        start = self.pos
        self.pos += n
        require(self.pos <= len(self.data), "incomplete PDSR")
        return self.data[start:self.pos]

    def var(self):
        n = 0
        for shift in range(0, 70, 7):
            b = self.take(1)[0]
            n |= (b & 127) << shift
            if b < 128:
                return n
        raise ValueError("invalid varint")

    def field(self):
        return self.take(self.var())


def controller(data, partial=False):
    stream = Reader(data)
    require(stream.take(6) == b"PDSR\x00\x01", "unknown PDSR format")
    header = Reader(stream.take(int.from_bytes(stream.take(2), "big")))
    role = None
    while header:
        key, value = header.take(1), header.field()
        if key == b"\x02":
            role = value
    require(role in (b"\0", b"\1"), "bad role")
    if role == b"\0":
        return None
    events, end, gap = [], 0, partial
    while stream:
        if partial and len(data)-stream.pos < 8:
            break
        size, crc = struct.unpack(">II", stream.take(8))
        if partial and len(data)-stream.pos < size:
            break
        buf = stream.take(size)
        require(zlib.crc32(buf) == crc, "bad PDSR block CRC")
        block = Reader(buf)
        start = block.var()
        at, frame = start, 0
        while block:
            kind, record = block.var(), Reader(block.field())
            if kind == 6:
                at += record.var()
                delta = record.var()
                frame += (delta >> 1) ^ -(delta & 1)
                status = record.take(1)[0]
                require(status <= 2, "unknown view status")
                decode, present = record.var(), record.var()
                ago = max(0, record.var()-1) if record else 0
                events.append(Event(at, frame, int(status == 0), decode, present, ago))
            elif kind == 14:
                gap = True
            elif kind == 15:
                end = start + record.var()
    return events, end or max((e.at_us for e in events), default=0), int(not gap and end > 0)


def archive(path):
    active = None
    with lzma.open(path, "rb") as f:
        for line in f:
            if line.startswith(b"M,"):
                require(active is None, "missing end record")
                _, code, role, _, bad, corrupt, cut = line.strip().split(b",")
                if role == b"Controller":
                    active = code.decode("ascii")
                    complete = int(not any(map(int, (bad, corrupt, cut))))
                    rows = []
            elif active and line.startswith(b"V,"):
                rows.append(Event(*map(int, line.split(b",")[1:])))
            elif active and line.startswith(b"G,"):
                complete = 0
            elif active and line.startswith(b"E,"):
                yield active, (rows, int(line.split(b",")[1]), complete)
                active = None
    require(active is None, "truncated event archive")


def additional(args):
    if args.november:
        ids = Counter()
        with tarfile.open(args.november, "r|xz") as files:
            for member in files:
                if not member.isfile() or not member.name.endswith((".pdsr", ".part")):
                    continue
                require(member.size <= 32*1024**2, "large recording")
                partial = member.name.endswith(".part")
                key = "U" if partial else "N"
                ids[key] += 1
                result = controller(files.extractfile(member).read(), partial)
                if result is not None:
                    yield f"{key}{ids[key]:04}", result
    if args.extra:
        for path in sorted(args.extra.glob("*.pdsr")):
            result = controller(path.read_bytes())
            if result is not None:
                yield "extra", result


def digest(rows):
    h = hashlib.sha256()
    for event in rows:
        require(min(event) >= 0 and event.handed in (0, 1), "invalid event")
        h.update(struct.pack(">6Q", *event))
    return h.hexdigest()


def write(path, rows):
    with path.open("w", encoding="utf-8", newline="") as f:
        w = csv.DictWriter(f, fieldnames=rows[0], lineterminator="\n")
        w.writeheader()
        w.writerows(rows)


def fresh(path):
    path.mkdir(parents=True, exist_ok=True)
    require(not any(path.iterdir()), "use a new output directory")


def supplemental_code(rows):
    manifest = Path(__file__).resolve().parents[1]/"seeds"/"extra.csv"
    with manifest.open(encoding="utf-8") as f:
        matches = [r["source"] for r in csv.DictReader(f)
                   if r["kind"] == "views" and int(r["samples"]) == len(rows)
                   and int(r["decode95_us"]) == q([e.decode_us for e in rows if e.decode_us])]
    require(len(matches) == 1, "supplemental recording missing or ambiguous")
    return matches[0]


def extract(args):
    fresh(args.out)
    seen, index = {}, []
    with (args.out/"receiver.csv.gz").open("wb") as raw, gzip.GzipFile(
            filename="", fileobj=raw, mode="wb", compresslevel=3, mtime=0) as out:
        out.write(("seed,"+",".join(Event._fields)+"\n").encode())
        for seed, (rows, end, complete) in itertools.chain(archive(args.events), additional(args)):
            require(rows and end >= max(e.at_us for e in rows), "empty or inconsistent trace")
            checksum = digest(rows)
            if checksum in seen:
                seen[checksum]["copies"] += 1
                continue
            if seed == "extra":
                seed = supplemental_code(rows)
            require(re.fullmatch("[PNU][0-9]{4}|X[0-9]{2}", seed), "unexpected recording code")
            entry = dict(seed=seed, events=len(rows), end_us=end, complete=complete,
                         copies=1, sha256=checksum)
            index.append(entry)
            seen[checksum] = entry
            out.write("".join(seed+","+",".join(map(str, row))+"\n" for row in rows).encode())
    require(index and len({r["seed"] for r in index}) == len(index), "bad index")
    write(args.out/"index.csv", index)
    print(len(index), "controller recordings,", sum(r["events"] for r in index), "events")


def recordings(root):
    with (root/"index.csv").open(encoding="ascii") as f:
        index = list(csv.DictReader(f))
    require(index and len({r["seed"] for r in index}) == len(index)
            and len({r["sha256"] for r in index}) == len(index), "empty or duplicate trace")
    with gzip.open(root/"receiver.csv.gz", "rt", encoding="ascii") as f:
        reader = csv.reader(f)
        require(next(reader, None) == ["seed", *Event._fields], "unexpected columns")
        for meta, (code, rows) in zip(index, itertools.groupby(reader, lambda r: r[0]), strict=True):
            require(code == meta["seed"] and re.fullmatch("[PNU][0-9]{4}|X[0-9]{2}", code), "bad seed")
            events = [Event(*map(int, row[1:])) for row in rows]
            require(len(events) == int(meta["events"]) and digest(events) == meta["sha256"],
                    "corrupt or incomplete event stream")
            yield code, events, int(meta["end_us"]), int(meta["complete"])


def q(values, pct=95):
    return sorted(values)[ceil(len(values)*pct/100)-1] if values else None


def cadence(times, end):
    gaps = [(b-a)/1000 for a, b in zip(times, times[1:])]
    return dict(frames=len(times), wall_fps=len(times)*1_000_000/end if end else None,
                first_ms=times[0]/1000 if times else None,
                last_to_end_ms=(end-times[-1])/1000 if times else None,
                gap_p50_ms=q(gaps, 50), gap_p95_ms=q(gaps), gap_p99_ms=q(gaps, 99),
                max_gap_ms=max(gaps, default=None), gaps_gt100=sum(t > 100 for t in gaps),
                gaps_gt250=sum(t > 250 for t in gaps), gaps_gt1000=sum(t > 1000 for t in gaps))


def projection(times, end):
    # First 60 Hz tick at or after each handoff. Keep the latest per slot.
    slots = {}
    for t in times:
        tick = (t*60+999_999)//1_000_000
        slots[tick] = t
    projected = [(tick*1_000_000+59)//60 for tick in slots]
    return [t for t in projected if t <= end], len(times)-len(slots), sum(t > end for t in projected)


def serial(events, scale):
    # Optimistic reassembly assumption. Keep observed decode-return order.
    free = 0
    waits, returns = [], []
    for e in events:
        if not 0 < e.first_ago_us <= e.at_us or not e.decode_us:
            return None
        arrived = e.at_us-e.first_ago_us
        start = max(free, arrived)
        waits.append((start-arrived)/1000)
        free = start + ceil(e.decode_us*scale) + e.present_us
        if e.handed:
            returns.append(free)
    return waits, returns


def session(seed, events, end, complete, scale):
    require(complete in (0, 1) and end >= events[-1].at_us
            and all(a.at_us <= b.at_us for a,b in zip(events, events[1:])), "bad timeline "+seed)
    seen, times, ready = set(), [], []
    for e in events:
        if e.handed and e.frame not in seen:
            times.append(e.at_us)
            ready.append(e.at_us + e.present_us)
            seen.add(e.frame)
    decode = [e.decode_us/1000 for e in events if e.decode_us]
    receive = [e.first_ago_us/1000 for e in events if 0 < e.first_ago_us <= e.at_us]
    present = [e.present_us/1000 for e in events if e.handed]
    # at_us is sampled before sink.deliver. Its return is a completion
    # proxy, not evidence of presentation on a physical display.
    ready.sort()
    projected, merged, outside = projection(ready, end)
    proxy = serial(events, scale) if complete and len({e.frame for e in events}) == len(events) else None
    row = dict(seed=seed, end_us=end, complete=complete, events=len(events),
               no_handoff=len(events)-len(present), repeat_ids=len(present)-len(times),
               first_packet_samples=len(receive), first_to_return_p95_ms=q(receive),
               decode_samples=len(decode), decode_p95_ms=q(decode), decode_p99_ms=q(decode, 99),
               present_p95_ms=q(present), merged60=merged, outside60=outside,
               evidence="partial" if not complete else "first_packet_and_return"
               if len(receive) == len(events) else "return_only_or_partial_arrival",
               motion_verdict="unknown", actual_display="unknown",
               serial_available=int(proxy is not None),
               serial_wait_p95_ms=q(proxy[0]) if proxy else None,
               serial_after_end=sum(t > end for t in proxy[1]) if proxy else None)
    for key, seq in (("handoff", times), ("completion", [t for t in ready if t <= end]),
                     ("project60", projected),
                     ("serial", [t for t in proxy[1] if t <= end] if proxy else [])):
        row.update({key+"_"+k: v if proxy or key != "serial" else None
                    for k, v in cadence(seq, end).items()})
    require(len(times) == len(projected)+merged+outside, "refresh accounting")
    return row


def replay(args):
    require(0 < args.decode_scale <= 100, "invalid decoder scale")
    rows = [session(*trace, args.decode_scale) for trace in recordings(args.input)]
    summary = dict(recordings=len(rows), events=sum(r["events"] for r in rows),
                   handoffs=sum(r["handoff_frames"] for r in rows),
                   evidence=dict(Counter(r["evidence"] for r in rows)),
                   serial_sessions=sum(r["serial_available"] for r in rows),
                   decode_scale=args.decode_scale,
                   integrity="pass", motion_verdict="unknown", actual_display="unknown")
    if args.sessions:
        with args.sessions.open(encoding="utf-8-sig") as f:
            expected = {r["seed"]: int(r["views"]) for r in csv.DictReader(f)
                        if r["role"] == "Controller"}
        require(expected == {r["seed"]: r["events"] for r in rows if r["seed"].startswith("P")},
                "controller inventory mismatch")
        summary["checked_archive_controllers"] = len(expected)
    fresh(args.out)
    write(args.out/"sessions.csv", rows)
    lines = ["# 接收侧回放", "",
             f"{len(rows)} 份录制，共 {summary['events']} 个解码交回事件。"
             f"其中 {summary['serial_sessions']} 份可运行串行服务假设，解码倍率 {args.decode_scale}。",
             "完整性校验通过。日志没有源变化和面板实显证据，不能据此判定运动卡顿或真实帧率达标。",
             "下表按录制总时长计算不同帧号首次交给界面的起始速率，含静止。间隔单位为毫秒。"
             "60 Hz 列是零相位刷新投影。串行列假设首包即收齐，仅为估算。空值表示证据不足。", "",
             "|短号|证据|交回数|界面交付率|间隔 P95|P99|最长|60 Hz 投影率|串行等待 P95|",
             "|---|---|---:|---:|---:|---:|---:|---:|---:|"]
    for row in rows:
        cells = [row[k] for k in ("seed", "evidence", "events", "handoff_wall_fps",
                                  "handoff_gap_p95_ms", "handoff_gap_p99_ms", "handoff_max_gap_ms",
                                  "project60_wall_fps", "serial_wait_p95_ms")]
        lines.append("|"+"|".join("" if v is None else f"{v:.3f}" if isinstance(v, float)
                                  else str(v) for v in cells)+"|")
    (args.out/"report.md").write_text("\n".join(lines)+"\n", encoding="utf-8")
    (args.out/"summary.json").write_text(json.dumps(summary, indent=2)+"\n", encoding="utf-8")
    print(summary)


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    commands = cli.add_subparsers(dest="command", required=True)
    parser = commands.add_parser("extract")
    parser.add_argument("--events", type=Path, required=True)
    parser.add_argument("--extra", type=Path)
    parser.add_argument("--november", type=Path)
    parser.add_argument("--out", type=Path, required=True)
    parser = commands.add_parser("replay")
    parser.add_argument("--input", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--sessions", type=Path)
    parser.add_argument("--decode-scale", type=float, default=1.0)
    args = cli.parse_args()
    (extract if args.command == "extract" else replay)(args)


if __name__ == "__main__":
    main()
