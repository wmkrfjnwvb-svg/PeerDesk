"""复验逐帧跟踪的透明性和采集源归属。只比较同一机器、同一构建的两次运行。"""

import argparse
import csv
import io
import os
from pathlib import Path
import subprocess


def check(binary, worlds, target):
    def replay(label, *options):
        fp = target / f"{label}.fp"
        result = subprocess.run(
            [binary, *options, *worlds], check=True, stdout=subprocess.PIPE,
            env=dict(os.environ, PEERDESK_E2E_FINGERPRINTS=str(fp)),
        )
        (target / f"{label}.csv").write_bytes(result.stdout)
        return result.stdout, fp.read_bytes()

    frames = target / "frames.csv"
    plain = replay("plain")
    traced = replay("traced", "--frames", frames)
    if plain != traced or len(plain[1].splitlines()) != len(worlds):
        raise ValueError("开启跟踪改变了指标或指纹，或指纹不完整")
    counts = {}
    for row in csv.DictReader(io.StringIO(plain[0].decode())):
        key = row["world_hash"], row["seed"]
        counts[key] = counts.get(key, 0) + int(row["frames_shown"])
    ended = set()
    with frames.open(newline="", encoding="utf-8") as stream:
        for row in csv.DictReader(stream):
            key = row["world_hash"], row["seed"]
            if key in ended or key not in counts:
                raise ValueError(f"重复或未知的世界 {key}")
            if row["event"] == "shown":
                counts[key] -= 1
                if int(row["captured_us"]) > int(row["at_us"]):
                    raise ValueError(f"显示早于采集 {key}")
            elif row["event"] == "end":
                ended.add(key)
    if any(counts.values()) or len(ended) != len(worlds):
        raise ValueError("逐帧记录与旧表不匹配，或输入世界重复")
    print(f"{len(ended)} 场的 CSV、指纹和实际显示帧数一致")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("target", type=Path)
    parser.add_argument("worlds", nargs="+", type=Path)
    args = parser.parse_args()
    args.target.mkdir()
    check(args.binary, args.worlds, args.target)
