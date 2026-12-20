"""Read the public November text sources in memory and emit only numeric signatures."""
import csv
import gzip
import re
import sys
import tarfile
from pathlib import Path

DATA = Path(__file__).resolve().parents[3] / "docs/research/data"
STATS = re.compile(r"(发送|接收) 帧 (\d+).*?画面 (\d+) kbps.*? RTT (\d+) ms")


def logs():
    for i, directory in enumerate(sorted((DATA / "user-logs").glob("2026-11-27*")), 1):
        for path in sorted(directory.glob("*.log.gz")):
            with gzip.open(path, "rb") as f:
                yield f"W{i}", f.read()
    with tarfile.open(DATA / "real-logs/real-logs-2026-11.tar.xz", "r|xz") as bundle:
        for member in bundle:
            if member.isfile() and member.name.endswith(".log"):
                yield "N1", bundle.extractfile(member).read()


def main():
    groups = {}
    for source, data in logs():
        stats = tuple(STATS.findall(data.decode("utf-8", "replace")))
        if not stats:
            raise ValueError("unrecognized legacy log")
        groups.setdefault(stats, []).append(source)
    out = csv.writer(sys.stdout, lineterminator="\n")
    out.writerow(["source", "groups", "copies", "tx_samples", "rx_samples", "rtt_max_ms", "cases"])
    for i, (stats, sources) in enumerate(groups.items(), 1):
        tx = sum(row[0] == "发送" for row in stats)
        rtt = max(int(row[-1]) for row in stats)
        tags = {"work"}
        if rtt >= 80:
            tags.add("rtt")
        for s in sources:
            tags.update({"W1": ["wake", "light"], "W2": ["decode", "drag"],
                         "W3": ["encode"], "N1": []}[s])
        out.writerow([f"N{i:03}", " ".join(sorted(set(sources))), len(sources),
                      tx, len(stats) - tx, rtt, " ".join(sorted(tags))])


if __name__ == "__main__":
    main()
