"""Compare only 1 s checkpoints that occurred on the same scene in all three runs."""
import csv
from pathlib import Path
import sys


def sample(root, key):
    result = {}
    for phase in range(16):
        with (root/"runs"/key/f"phase-{phase:02}"/"display.csv").open() as handle:
            for r in csv.DictReader(handle):
                if r["checkpoint"] != "1" or r["elapsed_us"] != "1000000":
                    continue
                identity = (phase, r["expected"])
                if identity in result:
                    raise ValueError("repeated 1s checkpoint")
                result[identity] = (int(r["critical_digits"]), int(r["critical_errors"]))
    return result


def main(roots):
    writer = csv.writer(sys.stdout, delimiter="\t", lineterminator="\n")
    writer.writerow("key family route common_digits first_err preview_err repeat_err only_outside_intersection_first only_outside_intersection_preview only_outside_intersection_repeat".split())
    with (roots[0]/"sample.tsv").open() as f:
        for row in csv.DictReader(f, delimiter="\t"):
            if row["mode"] != "text":
                continue
            results = [sample(root, row["key"]) for root in roots]
            keys = set.intersection(*(set(r) for r in results))
            if not keys or any(len({r[k][0] for r in results}) != 1 for k in keys):
                raise ValueError("no common digit samples")
            digits = sum(results[0][k][0] for k in keys)
            writer.writerow([row["key"], row["family"], row["route"], digits,
                             *(sum(r[k][1] for k in keys) for r in results),
                             *(sum(v[0] for k,v in r.items() if k not in keys) for r in results)])


if __name__ == "__main__":
    main([Path(p) for p in sys.argv[1:]])
