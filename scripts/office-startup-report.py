#!/usr/bin/env python3
"""Anonymous WebRTC desktop report for PeerDesk session_diag .tar.gz exports.

Python 3.10+, standard library. Example:
  python3 scripts/office-startup-report.py first.tar.gz latest.tar.gz \
    --last --window 16:19 --window 93:108

Read-only. Session IDs and controller UTC are internal join keys, never output.
Host and viewer clocks are independent; never subtract one from the other.
Controller times refer to sink handoff or GUI pull, NOT visible pixels.
"""
import argparse
import datetime as dt
import gzip
import hashlib
import io
import re
import struct
import sys
import tarfile
import zlib
from collections import Counter, defaultdict
from itertools import groupby, pairwise
from pathlib import Path
from typing import NamedTuple

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))
from office30.real.extract import Reader, require

MIB = 1 << 20
MAX_TAR = 64 * MIB
MAX_FILE = 32 * MIB
MAX_TOTAL = 192 * MIB
MAX_EVENTS = 400_000
US = 1_000_000


def members(paths):
    """Bound both compression layers, including tar headers. Never extract to disk."""
    remaining = MAX_TOTAL
    files = 0
    for path in paths:
        require(path.is_file() and path.stat().st_size <= MAX_TAR)
        limit = min(MAX_TAR, remaining)
        with gzip.open(path, "rb") as src:
            raw = src.read(limit + 1)
        require(len(raw) <= limit)
        remaining -= len(raw)
        with tarfile.open(fileobj=io.BytesIO(raw), mode="r:") as archive:
            for entry in archive:
                files += 1
                require(files <= 4096)
                if not entry.isfile():
                    continue
                require(not entry.issparse() and 0 <= entry.size <= MAX_FILE)
                if not entry.name.endswith((".pdsr.gz", ".log.gz", ".pdsr", ".log")):
                    continue
                limit = min(MAX_FILE, remaining)
                with archive.extractfile(entry) as payload:
                    if entry.name.endswith(".gz"):
                        with gzip.GzipFile(fileobj=payload) as src:
                            data = src.read(limit + 1)
                    else:
                        data = payload.read(limit + 1)
                        require(len(data) == entry.size)
                require(len(data) <= limit)
                remaining -= len(data)
                yield entry.name.endswith((".pdsr.gz", ".pdsr")), data


class Frame(NamedTuple):
    kind: int                   # 0 Content, 1 Refine, 2 Key (record.rs wire codes)
    size: tuple
    qp: int | None
    budget: int | None
    length: int
    encode_us: int | None
    rate: int | None


class View(NamedTuple):
    at: int
    decode: int
    present: int


class Record(NamedTuple):
    wall: int
    duration: int
    codec: bytes | None
    build: bytes | None
    fps: int
    frames: dict
    views: dict
    reactions: list
    unknown_views: int
    caps: int


def optional(r):
    value = r.var() if r else 0
    return value - 1 if value else None


def host_frame(r):
    # See core/record.rs Record::get. Use actual width/height; the requested
    # scale may already have changed when a GPU returns an older frame.
    r.var()                     # captured_ago_us
    kind = r.byte()
    r.blob()                    # Never emit free-form key-frame reasons.
    budget = optional(r)
    outcome = r.byte()
    require(kind <= 2 and outcome <= 3)
    length = None if outcome else r.var()
    r.var()                     # requested scale
    w, h = optional(r), optional(r)
    timing = r.byte()
    require(timing <= 1)
    enc = [r.var() for _ in range(5)][-1] if timing else None
    r.byte()                    # hardware flag
    qp, rate = optional(r), optional(r)
    if outcome:
        return None
    require(w and h and max(w, h) <= 65535 and length and length < 2**32)
    require(qp is None or qp <= 51)
    return Frame(kind, (w, h), qp, budget, length, enc, rate)


def parse(data):
    stream = Reader(data)
    require(stream.take(6) == b"PDSR\x00\x01")
    header = Reader(stream.take(int.from_bytes(stream.take(2), "big")))
    meta = {}
    while header:
        tag = header.var()
        require(tag not in meta)
        meta[tag] = header.blob()
    sid, role, wall = (meta.get(k, b"") for k in (1, 2, 3))
    require(len(sid) in (0, 16) and role in (b"\0", b"\1") and len(wall) == 8)
    fps = Reader(meta[10]).var() if 10 in meta else 0
    caps = Reader(meta[13]).var() if 13 in meta else 0
    frames, views, reactions = {}, {}, []
    unknown, count, duration = 0, 0, None
    tallies = Counter()
    while stream:
        size, crc = struct.unpack(">II", stream.take(8))
        require(0 < size <= MIB)
        body = stream.take(size)
        require(zlib.crc32(body) == crc)
        block = Reader(body)
        base = block.var()
        at, ids = defaultdict(lambda: base), Counter()
        while block:
            count += 1
            require(count <= MAX_EVENTS and duration is None)
            tag, r = block.var(), Reader(block.blob())
            at[tag] += r.var()
            require(at[tag] < 2**64 and tag != 14)  # No journal gaps.
            if tag in (2, 6):
                ids[tag] += r.signed()
                i = ids[tag]
                require(0 <= i < 2**32)
            if tag == 2:
                require(role == b"\0")
                frame = host_frame(r)
                if frame:
                    require(i and i not in frames)
                    frames[i] = frame
            elif tag == 6:
                status, decode, present = r.byte(), r.var(), r.var()
                require(role == b"\1" and status <= 2)
                if status == 0:
                    if not i:
                        unknown += 1
                    else:
                        require(i not in views)
                        views[i] = View(at[tag], decode, present)
            elif tag == 7:
                n, median, peak = r.var(), r.var(), r.var()
                require(role == b"\1" and 0 < n <= 2**32 - 1 and median <= peak)
                reactions.append((at[tag], n, median, peak))
            elif tag == 15:
                require(r.byte() <= 4)
                duration = r.var()
                require(duration == at[tag] and r.var() == len(tallies))
                for _ in range(len(tallies)):
                    kind = r.var()
                    require(kind in tallies and r.var() == tallies.pop(kind) and r.var() == 0)
                continue
            tallies[tag] += 1
    require(duration is not None and not tallies)
    record = Record(int.from_bytes(wall, "big"), duration, meta.get(7),
                    meta.get(5), fps, frames, views, reactions, unknown, caps)
    return (sid, role[0]), record, count


# sessionlog.rs includes a 30 s lead-in and a 5 s tail. Use only declared
# controller attachments. Deduplicate selected numeric events across exports.
EVENT = re.compile(
    rb"pull_frame_gap_wait_us=([0-9/,]+)|"
    rb"rtc_input_to_sink missing=(\d+) response_frame_us=([0-9/,]*) omitted=(\d+)"
)
FIRST = re.compile(r"观看窗口首次取图 .*?距窗口启动 (\d+) ms")


def logs(data, by_prefix):
    header, _, body = data.partition(b"\n")
    keys = re.findall(rb"controller/([a-fA-F0-9]{8})\b", header)
    if not keys or not header.startswith(b"[session_diag "):
        return
    require(len(keys) <= 32)
    selected = 0
    for line in io.BytesIO(body):
        match = EVENT.search(line)
        first = FIRST.search(line.decode("utf-8", "ignore")) if "首次取图".encode() in line else None
        if not match and not first:
            continue
        selected += len(keys)
        require(len(line) <= 64 * 1024 and selected <= MAX_EVENTS)
        stamp = dt.datetime.strptime(line[:24].decode("ascii"), "%Y-%m-%d %H:%M:%S.%fZ")
        utc = stamp - dt.datetime(1970, 1, 1)
        at = (utc.days * 86400 + utc.seconds) * US + utc.microseconds
        if first:
            item = at, "window", int(first[1])
        elif match[1]:
            item = at, "pull", match[1]
        else:
            item = at, "input", (int(match[2]), match[3], int(match[4]))
        for key in keys:
            by_prefix[bytes.fromhex(key.decode())].add(item)


def numbers(raw, width):
    for chunk in (raw.split(b",") if raw else ()):
        row = tuple(map(int, chunk.split(b"/")))
        require(len(row) == width and all(0 <= x < 2**64 for x in row))
        yield row


def evidence(viewer, lines):
    """No interpolation to a substitute frame when a sink delivery was skipped."""
    v = viewer.views
    pulls, samples, window = {}, [], set()
    missing = omitted = 0
    input_log = False
    good = True
    for at, kind, values in sorted(lines):
        t = at - viewer.wall
        if not -1000 <= t <= viewer.duration + 2 * US:
            continue
        if kind == "window":
            window.add(values)
        elif kind == "pull":
            for i, gap, wait in numbers(values, 3):
                row = (gap, wait)
                if i not in v or pulls.setdefault(i, row) != row:
                    good = False
        else:
            input_log = True
            missed, raw, skipped = values
            missing += missed
            omitted += skipped
            rows = list(numbers(raw, 2))
            if rows:
                x = sorted(delay for _, delay in rows)
                samples.append((t, rows, (len(x), x[len(x) // 2], x[-1])))
    # Check the whole chain against independently recorded delivery time.
    # First handoff is dated before sink.deliver, the GUI timer starts inside it.
    prev = None
    ordered = {}
    for i, f in v.items():
        if i not in pulls:
            continue
        gap, wait = pulls[i]
        t = f.at + wait
        if prev is None:
            good &= gap == 0
        else:
            before, cost = prev
            good &= abs(t - before - gap) <= 2000 + cost + f.present
        prev = t, f.present
        ordered[i] = pulls[i]
    if not good:
        ordered.clear()
    # Match every count, upper median and maximum to the PDSR second.
    exact = bool(samples) and not omitted and len(samples) == len(viewer.reactions)
    for (t, rows, stats), (end, *expected) in zip(samples, viewer.reactions):
        exact &= (abs(t - end) <= 250_000 and stats == tuple(expected)
                  and all(i in v and v[i].at <= end for i, _ in rows))
    responses = [row for _, rows, _ in samples for row in rows] if exact else []
    first = next(iter(window)) if len(window) == 1 and ordered else None
    return ordered, responses, first, missing if input_log else "-", omitted if input_log else "-"


def rank(seq, percent=95):
    vals = sorted(x for x in seq if x is not None)
    return vals[(len(vals) * percent - 1) // 100] if vals else None


def fmt(value, div=1):
    return "-" if value is None else f"{value / div:.3f}"


def interval_stats(sequence):
    gaps = [b - a for a, b in pairwise(sequence)]
    return "/".join(fmt(rank(gaps, p), 1000) for p in (95, 99))


def response_bounds(reactions):
    # Upper median is sorted[n//2]. For the smallest possible P95 put every
    # unknown below it at zero; for the largest, fill to the next known value.
    low, high = Counter(), Counter()
    total = 0
    for _, n, med, peak in reactions:
        k = n // 2
        require(n > 2 or med == peak)
        low[0] += k
        low[med] += n - k - 1
        low[peak] += 1
        high[med] += k + 1
        high[peak] += n - k - 1
        total += n

    def p95(bins):
        num = 0
        for delay, count in sorted(bins.items()):
            num += count
            if num * 100 >= 95 * total:
                return delay

    return total, p95(low), p95(high)


def window_report(start, end, frames, views, pulls):
    active = [i for i, v in views.items()
              if start <= v.at < end and i in frames and frames[i].kind == 0]
    pulled = [i for i in active if i in pulls]
    seconds = (end - start) / US
    qp = [frames[i].qp for i in active]
    rate = sum(frames[i].length for i in active) * 8 / (end - start)
    return (f"  {start/US:g}–{end/US:g}s 变化={len(active)} "
            f"交图/其中已取fps={len(active)/seconds:.2f}/"
            f"{fmt(len(pulled), seconds) if pulls else '-'} "
            f"交图间隔P95/P99={interval_stats(views[i].at for i in active)}ms "
            f"解码P95={fmt(rank(views[i].decode for i in active), 1000)}ms "
            f"QP中位={rank(qp, 50)} 变化帧载荷={rate:.3f}Mbps")


def report(number, host, viewer, lines, windows):
    h, v = host.frames, viewer.views
    ids = [i for i in v if i in h]
    require(ids and viewer.duration > 0 and len(ids) == len(v))
    pulls, samples, first_ms, missing, omitted = evidence(viewer, lines)
    build = "未知" if not (host.build and viewer.build) else (
        "相同" if host.build == viewer.build else "不同")
    out = [f"会话 {number} 版本={build} 上限={host.fps}fps 长度={viewer.duration/US:.3f}s "
           f"受理={len(h)} 交图={len(v)+viewer.unknown_views} 配对={len(ids)} "
           f"取图记录={len(pulls) or '-'}"]
    first = next(iter(v))
    out.append(f"  首次有编号交图={fmt(v[first].at, 1000)}ms "
               f"窗口启动至首次取图={first_ms if first_ms is not None else '-'}ms")
    groups = groupby(ids, key=lambda i: h[i].size)
    previous = None
    for idx, ((w, height), batch) in enumerate(groups):
        group = list(batch)
        i = group[0]
        f = h[i]
        change = [h[k] for k in group if h[k].kind == 0]
        measured = [row.qp for row in change if row.qp is not None]
        first30 = next((k for k in group if h[k].qp is not None and h[k].qp <= 30), None)
        gap = v[i].at - v[previous].at if previous is not None else None
        previous = group[-1]
        if idx >= 20:
            if idx == 20:
                out.append("  其余尺寸段省略")
            continue
        out.append(
            f"  #{i}–{previous} {v[i].at/US:.3f}s {w}×{height} "
            f"起帧={('变化','补清','关键')[f.kind]} QP={f.qp} "
            f"字节/预算={f.length}/{f.budget} 编码={fmt(f.encode_us,1000)}ms "
            f"交图间隙={fmt(gap,1000)}ms 首次QP≤30={fmt(v[first30].at,US) if first30 else '-'}s "
            f"变化={len(change)} QP中位/P95={rank(measured,50)}/{rank(measured)} "
            f"QP≥44={sum(x >= 44 for x in measured)}/{len(measured)} "
            f"分配中位={fmt(rank((x.rate for x in change),50),US)}Mbps"
        )
        refined = []
        for k in group[1:]:
            if h[k].kind != 1:
                break
            refined.append(k)
        if refined:
            last = refined[-1]
            out.append(f"    紧随补清={len(refined)}帧/{sum(h[k].length for k in refined)}B "
                       f"至{v[last].at/US:.3f}s QP={h[last].qp}")
    if host.caps & viewer.caps & (1 << 15):  # INPUT_STAMP
        n, lo, hi = response_bounds(viewer.reactions)
        if samples:
            lo = hi = rank(delay for _, delay in samples)
        p95 = fmt(lo, 1000) if lo == hi else f"{lo/1000:.3f}–{hi/1000:.3f}"
        matched = [(delay + pulls[i][1], v[i].present) for i, delay in samples if i in pulls]
        earliest = rank(max(0, end - cost) for end, cost in matched)
        latest = rank(end for end, _ in matched)
        interval = fmt(earliest, 1000)
        if earliest != latest:
            interval += "–" + fmt(latest, 1000)
        out.append(f"  输入→交图 n={n} P95={p95}ms "
                   f"最大={fmt(max((x[3] for x in viewer.reactions), default=None),1000)}ms "
                   f"逐次核实={len(samples)} 未匹配输入={missing} 逐条日志截短={omitted} "
                   f"同帧取图={len(matched)}/{n} 输入→取图估计P95={interval}ms")
    else:
        out.append("  未确认双方具备输入时间戳，输入延迟未知")
    waits = [wait for _, wait in pulls.values()]
    gaps = [gap for gap, _ in pulls.values()][1:]
    fps = len(gaps) * US / sum(gaps) if sum(gaps) else None
    out.append(f"  GUI 全取图（含静止及补清）fps={fmt(fps)} "
               f"间隔P95/P99={fmt(rank(gaps),1000)}/{fmt(rank(gaps,99),1000)}ms "
               f"等待P95={fmt(rank(waits),1000)}ms")
    for start, end in windows:
        if end <= viewer.duration:
            out.append(window_report(start, end, h, v, pulls))
        else:
            out.append("  所选窗口超过会话长度")
    return "\n".join(out)


def window(value):
    try:
        start, end = (round(float(v) * US) for v in value.split(":"))
        require(0 <= start < end <= 2**64 - 1)
        return start, end
    except (ValueError, OverflowError):
        raise argparse.ArgumentTypeError("窗口应为起秒:止秒") from None


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("archives", type=Path, nargs="+")
    parser.add_argument("--last", action="store_true", help="最新一对完整记录")
    parser.add_argument("--window", type=window, action="append", default=[],
                        help="控制端交图时间范围，秒，左闭右开，可重复")
    opt = parser.parse_args()
    recordings, seen, by_prefix = {}, set(), defaultdict(set)
    events = duplicates = unpaired = 0
    for is_record, data in members(opt.archives):
        signature = hashlib.sha256(data).digest()
        if signature in seen:
            duplicates += 1
            continue
        seen.add(signature)
        if not is_record:
            logs(data, by_prefix)
            continue
        key, record, n = parse(data)
        events += n
        require(events <= MAX_EVENTS)
        if not key[0]:
            unpaired += 1
            continue
        require(key not in recordings)  # Ambiguous captures are never merged.
        recordings[key] = record
    sids = {sid for sid, _ in recordings}
    prefixes = Counter(sid[:4] for sid in sids)
    pairs = sorted((recordings[sid, 1].wall, sid) for sid in sids
                   if (sid, 0) in recordings and (sid, 1) in recordings)
    require(pairs)
    unpaired += len(recordings) - 2 * len(pairs)
    reports = [f"配对={len(pairs)} 未配对={unpaired} 重复附件={duplicates}"]
    for index, (_, sid) in enumerate(pairs, 1):
        if opt.last and index != len(pairs):
            continue
        host, viewer = recordings[sid, 0], recordings[sid, 1]
        require(host.codec == viewer.codec == b"h264")
        rtc = (1 << 0) | (1 << 5)  # H264 and RTC_H264
        require(host.caps & viewer.caps & rtc == rtc)
        lines = by_prefix.get(sid[:4], ()) if prefixes[sid[:4]] == 1 else ()
        reports.append(report(index, host, viewer, lines, opt.window))
    reports.append("时间从控制端会话起算；分位数用最近秩，范围为可证上下界。"
                   "窗口按交图时刻选帧，变化帧排除关键帧和补清。"
                   "取图估计仅用同帧样本，以交图延迟加 GUI 等待为上限，下限扣除可能重叠的交图耗时。"
                   "取图不证明屏幕已点亮，QP 不证明文字可读。")
    print("\n".join(reports))


if __name__ == "__main__":
    try:
        main()
    except (OSError, EOFError, ValueError, OverflowError, RecursionError,
            tarfile.TarError, zlib.error, struct.error):
        sys.exit("无法核实归档、PDSR 完整性或会话配对，未发布指标。")
