"""用同次 trace --departures 的反馈、补片原因、出队和实显逐片对账。"""
import argparse
import csv
from pathlib import Path
import runpy
import sys

rows = runpy.run_path(str(Path(__file__).with_name("ack_evidence.py")))["rows"]
COLUMNS = ("trace report frame fragment sent_us wait_us decision_us seq departed_us "
           "wire_bytes arrived_us shown_us status").split()


def audit(folder):
    raise ValueError(f"{folder}: 还没有逐片核对")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("traces", nargs="+", type=Path)
    args = parser.parse_args()
    try:
        events = [event for folder in args.traces for event in audit(folder)]
    except (OSError, csv.Error, ValueError, KeyError) as error:
        print(f"invalid evidence: {error}", file=sys.stderr)
        return 2
    writer = csv.writer(sys.stdout, lineterminator="\n")
    writer.writerow(COLUMNS)
    writer.writerows(events)
    return 0


if __name__ == "__main__":
    sys.exit(main())
