"""Offline A/B audit. Run python3 scripts/latency_ab.py export.tar.gz [more.log.gz ...].

Emit a CSV row per transport connection. Use matching hardware, route, application
and workload for comparisons. Do not average individual session percentiles.
p95_le60 counts stamped responses only. Inspect unanswered, pending_at_close and
shared_frame_inputs before comparing them to pixel-verified input latency.
"""
import csv
import gzip
import math
from pathlib import Path
import re
import sys
import tarfile
from collections import Counter, defaultdict


LIMIT = 64 << 20
TAG = re.compile(r"\bab_id=([a-f0-9]{8}) ab_group=([AB]) host_ack=([01])\b")
DISPLAY = re.compile(
    r"\brole=display id=([a-f0-9]{8}) group=([AB]) host_ack=([01]) "
    r"d3d11=(Active|Trying|Fallback|Off|Unsupported)\b"
)
HOST = re.compile(r"\brole=host id=([a-f0-9]{8}) group=([AB])\b")
FIELDS = (
    "responses p50_ceil_ms p95_ceil_ms le75 gt200 unanswered input_gap_gt200 "
    "decode_overflows max_display_gap_us pending_at_close"
).split()
HEADER = ["session", "group", "host_ack", "host_log", "d3d11_seen", "coverage",
          "stamped", *FIELDS, "detail_n", "omitted", "p50_ms", "p95_ms", "le75_pct",
          "le60", "le60_pct", "gt60", "p95_le60", "shared_frame_inputs"]


def lines(stream, name):
    reader = gzip.GzipFile(fileobj=stream) if name.endswith(".gz") else stream
    data = reader.read(LIMIT + 1)
    if len(data) > LIMIT:
        raise ValueError("单个日志超过 64 MiB")
    yield from data.decode("utf-8", errors="replace").splitlines()


def read_logs(path):
    if path.name.endswith((".tar.gz", ".tgz")):
        with tarfile.open(path, "r|gz") as archive:
            for obj in archive:
                if obj.isfile() and obj.name.endswith((".log", ".log.gz")):
                    with archive.extractfile(obj) as stream:
                        yield from lines(stream, obj.name)
    else:
        with path.open("rb") as stream:
            yield from lines(stream, path.name)


def audit(paths):
    details = defaultdict(dict)
    totals = defaultdict(set)
    states = defaultdict(set)
    hosts = set()
    for path in paths:
        for line in read_logs(path):
            display = DISPLAY.search(line)
            if display:
                states[display.groups()[:3]].add(display[4])
            host = HOST.search(line)
            if host:
                hosts.add(host.groups())
            tag = TAG.search(line)
            if not tag:
                continue
            key = tag.groups()
            if "latency_ab_summary v=1 " in line:
                record = dict(re.findall(r"\b([a-z0-9_]+)=(NA|true|false|\d+)\b", line))
                if all(i in record for i in ["stamped", *FIELDS[:-1]]):
                    totals[key].add(tuple(record.get(i, "") for i in ["stamped", *FIELDS, "le60"]))
            elif "response_frame_us=" in line:
                # Consecutive exports may include the same 35 seconds. The timestamp
                # and entire line identify a window. Never deduplicate inside a window.
                details[key][line] = None

    for key in sorted(set(totals) | set(details)):
        end = totals[key]
        state = "|".join(sorted(states[key])) or "unknown"
        output = [*key, int(key[:2] in hosts), state]
        if key[0] == "00000000" or len(end) > 1:
            yield [*output, "ambiguous_id", *([""] * (len(HEADER) - 6))]
            continue
        stamped, *stats, reported60 = next(iter(end), ["unknown"] + [""] * (len(FIELDS) + 1))
        frames = Counter()
        samples = []
        omitted = 0
        for line in details[key]:
            data = line.split("response_frame_us=", 1)[1].split(" ", 1)[0]
            for frame, us in re.findall(r"(?:^|,)(\d{1,10})/(\d{1,10})(?=,|$)", data):
                frames[int(frame)] += 1
                samples.append(int(us))
            missing = re.search(r"\bomitted=(\d{1,10})\b", line)
            if missing:
                omitted += int(missing[1])
        samples.sort()
        n = len(samples)
        within = sum(us <= 75_000 for us in samples)
        within60 = sum(us <= 60_000 for us in samples)
        slow = sum(us > 200_000 for us in samples)
        if stamped == "false":
            coverage = "unstamped"
        elif not end:
            coverage = "no_summary"
        elif (omitted or (stats[0], stats[3], stats[4]) != (str(n), str(within), str(slow))
              or reported60 not in ("", str(within60))):
            coverage = "partial"
        else:
            coverage = "complete"
        metrics = [""] * 8
        if coverage == "complete" and n:
            metrics = [samples[math.ceil(n*p/100)-1] / 1000 for p in (50, 95)]
            metrics.extend([round(100 * within / n, 2), within60, round(100 * within60 / n, 2),
                            n - within60, int(within60 >= math.ceil(n * 95 / 100)),
                            sum(count for count in frames.values() if count > 1)])
        yield [*output, coverage, stamped, *stats, n, omitted, *metrics]


if __name__ == "__main__":
    if len(sys.argv) < 2:
        raise SystemExit(__doc__)
    rows = list(audit(map(Path, sys.argv[1:])))
    if not rows:
        raise SystemExit("未找到带 A/B 标记的控制端响应或汇总")
    writer = csv.writer(sys.stdout)
    writer.writerow(HEADER)
    writer.writerows(rows)
