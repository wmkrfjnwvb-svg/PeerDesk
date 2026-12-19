"""Extract per-frame stages from one local client log or one server .log.gz file.

Keep sessions and roles separate. Timestamps are local to the reporting endpoint.
"""
import argparse
import csv
import gzip
import re
import sys
from pathlib import Path

FIELDS = {
    "host": "captured_us read_us encoding_block_us cadence_us reference_us flight_us "
            "pacer_us prepare_us job_us worker_us encode_us finish_us queued_bytes",
    "peer": "arrived_us assembly_us queue_us decode_us report_age_us",
    "view": "end_us assembly_us dispatch_us queue_us decode_us return_us delivery_us",
}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("role", choices=FIELDS)
    parser.add_argument("file", type=Path)
    args = parser.parse_args()
    header = ["frame", "status", *FIELDS[args.role].split()]
    writer = csv.writer(sys.stdout, lineterminator="\n")
    writer.writerow(header)
    pattern = re.compile(rf"\b{args.role}_stages_us=([0-9a-z,/-]+) omitted=([0-9]+)")
    open_log = gzip.open if args.file.suffix == ".gz" else open
    count = omitted = 0
    with open_log(args.file, "rt", encoding="utf-8", errors="replace") as stream:
        for line in stream:
            match = pattern.search(line)
            if not match:
                continue
            omitted += int(match[2])
            for item in match[1].split(","):
                row = item.split("/")
                if len(row) != len(header) or not row[0].isdigit() or not all(
                    field == "-" or field.isdigit() for field in row[2:]
                ):
                    raise ValueError("malformed per-frame timing record")
                writer.writerow(row)
                count += 1
    print(f"rows={count} omitted={omitted}", file=sys.stderr)
    if not count:
        raise SystemExit("No matching timing records")


if __name__ == "__main__":
    main()
