"""Export numeric host observations only. No raw metadata, strings or device clocks."""
import argparse
import csv
import hashlib
import lzma
import re
import struct
import tarfile
import zlib
from bisect import bisect_left
from collections import Counter, defaultdict
from contextlib import ExitStack
from dataclasses import dataclass, field
from pathlib import Path

LEGACY = Path(__file__).resolve().parents[3] / "docs/research/data/real-logs/real-logs-2026-11.tar.xz"
HEADERS = {
    "frames": "source,frame_id,done_us,capture_us,encode_us,bytes,kind,rate_bps,rtt_us,feedback_us,settled_us,queue_us,loss_permille,in_flight_bytes,fps,budget_bytes,qp,hardware",
    "feedback": "source,at_us,rtt_us,queue_us,loss_permille,in_flight_bytes,rate_bps,floor",
    "measures": "source,at_us,frame_id,sent,arrived,lost,send_span_us,recv_span_us,wire_bytes,first_send_us,capacity_before_bps,capacity_after_bps",
    "coverage": "source,role,frames,views,feedback,no_output,measures,complete,duplicate_of",
}


def require(ok):
    if not ok:
        raise ValueError("invalid recording or unexpected coverage")


@dataclass
class Session:
    source: str
    role: int
    fps: int
    frames: list = field(default_factory=list)
    feedback: list = field(default_factory=list)
    views: list = field(default_factory=list)
    measures: list = field(default_factory=list)
    no_output: int = 0
    gaps: int = 0
    ends: int = 0

    def signature(self):
        # Match normalized event sequences, not session metadata or file names.
        events = [(t, i, size) for t, i, _, size, *_ in self.frames] or self.views
        return (self.role, hashlib.sha256(str(events).encode("ascii")).digest()) if events else None


def archived(path):
    s = None
    with lzma.open(path, "rt", encoding="ascii") as src:
        for line in src:
            tag, *v = line.rstrip().split(",")
            if tag == "M":
                if s is not None:
                    yield s
                require(re.fullmatch(r"P[0-9]{4}", v[0]) and v[1] in ("Host", "Controller"))
                s = Session(v[0], int(v[1] == "Controller"), int(v[2]), gaps=sum(map(int, v[3:])))
            elif tag == "F":
                t, i, kind, size, budget, qp, hw, enc, age, _, _ = map(int, v)
                s.frames.append((t, i, kind, size, enc or None, age or None, budget or None, None if qp == 255 else qp, hw))
            elif tag == "B":
                s.feedback.append(tuple(map(int, v)))
            elif tag == "P":
                s.measures.append((*map(int, v), None, None, None))
            elif tag == "V":
                s.views.append((int(v[0]), int(v[1]), int(v[3])))
            elif tag == "N":
                s.no_output += 1
            elif tag == "E":
                s.ends += 1
            elif tag == "G":
                s.gaps += 1
            else:
                require(tag in ("T", "R"))
    if s is not None:
        yield s


class Reader:
    def __init__(self, data):
        self.data, self.pos = data, 0

    def __bool__(self):
        return self.pos < len(self.data)

    def take(self, n):
        self.pos += n
        require(self.pos <= len(self.data))
        return self.data[self.pos-n:self.pos]

    def byte(self):
        return self.take(1)[0]

    def var(self):
        value = 0
        for shift in range(0, 64, 7):
            b = self.byte()
            value |= (b & 127) << shift
            if b < 128:
                require(value < 2**64)
                return value
        raise ValueError("invalid varint")

    def signed(self):
        v = self.var()
        return (v >> 1) ^ -(v & 1)

    def blob(self):
        return self.take(self.var())


def parse(data, source):
    r = Reader(data)
    require(r.take(6) == b"PDSR\x00\x01")
    header = Reader(r.take(int.from_bytes(r.take(2), "big")))
    role, fps = None, 0
    while header:
        tag, b = header.byte(), header.blob()
        if tag == 2:
            role = Reader(b).byte()
        elif tag == 10:
            fps = Reader(b).var()
    require(role in (0, 1))
    s = Session(source, role, fps)
    while r:
        n, crc = struct.unpack(">II", r.take(8))
        block = r.take(n)
        require(zlib.crc32(block) == crc)
        buf = Reader(block)
        base = buf.var()
        times = defaultdict(lambda: base)
        ids = Counter()
        while buf:
            tag, q = buf.var(), Reader(buf.blob())
            times[tag] += q.var()
            t = times[tag]
            if tag in (1, 2, 6):
                ids[tag] += q.signed()
                i = ids[tag]
                require(i >= 0)
            if tag == 1:
                queue, loss = q.var(), q.var()
                q.var(), q.signed(), q.var()
                rtt, flight = q.var(), q.var()
                q.byte()
                s.feedback.append((t, rtt, queue, loss, flight, q.var(), i))
            elif tag == 2:
                age, kind = q.var(), q.byte()
                q.blob()
                budget = q.var()
                status = q.byte()
                require(kind <= 2 and status <= 3)
                if status:
                    s.no_output += 1
                    continue
                size = q.var()
                q.var(), q.var(), q.var()
                enc = [q.var() for _ in range(5)][-1] if q.byte() else None
                hw = q.byte() & 1
                qp = q.var() if q else 0
                s.frames.append((t, i, (0, 2, 1)[kind], size, enc, age-1 if age else None,
                                 budget-1 if budget else None, qp-1 if qp else None, hw))
            elif tag == 6:
                q.byte()
                s.views.append((t, i, q.var()))
            elif tag == 8 and q.byte() == 0:
                ids[tag] += q.signed()
                sent, arrived, lost, size, age, span = [q.var() for _ in range(6)]
                q.var()
                recv = q.var()
                q.var(), q.var(), q.byte(), q.var(), q.var()
                first = t - age + 1 if 0 < age <= t + 1 else None
                s.measures.append((t, ids[tag], sent, arrived, lost, span, recv, size,
                                   first, q.var(), q.var()))
            elif tag == 14:
                s.gaps += 1
            elif tag == 15:
                s.ends += 1
    return s


def legacy(partial=False):
    with tarfile.open(LEGACY, "r|xz") as tar:
        i = 0
        for m in tar:
            if m.isfile() and m.name.endswith(".part" if partial else ".pdsr"):
                i += 1
                yield parse(tar.extractfile(m).read(), f"U{i:04}" if partial else f"N{i:04}")


def timeline(s):
    times = [row[0] for row in s.feedback]
    high, settled = 0, {}
    for t, *_, floor in s.feedback:
        require(floor <= len(s.frames))
        for i in range(high + 1, floor + 1):
            settled[i] = t
        high = max(high, floor)
    prev = 0
    for expected, (t, i, kind, size, enc, age, budget, qp, hw) in enumerate(s.frames, 1):
        require(i == expected and t >= prev and size > 0 and kind in (0, 1, 2))
        prev = t
        idx = bisect_left(times, t) - 1
        fb, rtt, queue, loss, flight, rate, _ = s.feedback[idx] if idx >= 0 else (None,) * 7
        capture = t - age if age is not None and age <= t else None
        stamp = settled.get(i)
        require(stamp is None or stamp >= t)
        yield (s.source, i, t, capture, enc, size, kind, rate, rtt, fb, stamp,
               queue, loss, flight, s.fps or None, budget, qp, hw)


def generate(events, logs, out):
    out.mkdir(parents=True, exist_ok=True)
    require(not any(out.iterdir()))
    with ExitStack() as stack:
        w = {}
        headers = dict(HEADERS)
        for key in ("frames", "feedback", "coverage"):
            headers["partial_" + key] = HEADERS[key]
        headers["supplement"] = HEADERS["measures"]
        for name, header in headers.items():
            dest = stack.enter_context((out / (name + ".csv")).open("x", encoding="ascii", newline=""))
            dest.write(header + "\n")
            w[name] = csv.writer(dest, lineterminator="\n")
        seen = {}

        def emit(s):
            sig = s.signature()
            duplicate = seen.get(sig)
            complete = int(s.ends == 1 and not s.gaps)
            w["coverage"].writerow([s.source, s.role, len(s.frames), len(s.views), len(s.feedback),
                                     s.no_output, len(s.measures), complete, duplicate])
            if duplicate and complete and s.source.startswith("D"):
                w["supplement"].writerows((duplicate, *row) for row in s.measures)
            if duplicate or not complete:
                return
            if sig:
                seen[sig] = s.source
            if s.role == 0:
                s.feedback.sort(key=lambda row: row[0])
                w["frames"].writerows(timeline(s))
                for key in ("feedback", "measures"):
                    w[key].writerows((s.source, *row) for row in getattr(s, key))

        for s in archived(events):
            emit(s)
        if logs:
            unique = {p.read_bytes() for p in logs.glob("*.pdsr")}
            extra = [parse(data, "") for data in unique]
            extra.sort(key=lambda s: (len(s.frames) + len(s.views), s.signature()))
            x = d = 0
            for s in extra:
                if s.signature() in seen:
                    d += 1
                    s.source = f"D{d:02}"
                else:
                    x += 1
                    s.source = f"X{x:02}"
                emit(s)
        for s in legacy():
            emit(s)
        for s in legacy(partial=True):
            duplicate = seen.get(s.signature())
            w["partial_coverage"].writerow([s.source, s.role, len(s.frames), len(s.views),
                                           len(s.feedback), s.no_output, len(s.measures), 0, duplicate])
            if not duplicate and not s.gaps and s.role == 0:
                s.feedback.sort(key=lambda row: row[0])
                w["partial_frames"].writerows(timeline(s))
                w["partial_feedback"].writerows((s.source, *row) for row in s.feedback)


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--events", required=True, type=Path)
    cli.add_argument("--logs", type=Path)
    cli.add_argument("--out", type=Path, required=True)
    args = cli.parse_args()
    generate(args.events, args.logs, args.out)
