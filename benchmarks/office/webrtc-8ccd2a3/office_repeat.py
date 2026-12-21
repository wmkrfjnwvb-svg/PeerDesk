"""Audit the held-aside repeat of the four 4G interaction tasks per arm, without adding baseline receipts."""
from collections import Counter
import json
from pathlib import Path
import sys

ROOT = Path(__file__).resolve().parent
sys.path.insert(0, str(ROOT))
from office_motion import TRIALS, estimates, scrolling
import action_chain as a
from four_way import check

FIELDS = ("issued", "visible", "timely", "visible_p95_us", "deadline_us", "steady_fps",
          "gap_p99_us", "age_p95_us", "transport_bps", "verdict",
          "critical_errors_500000", "critical_digits_500000",
          "critical_errors_1000000", "critical_digits_1000000")


def audit(base):
    roster, parent = a.q.roster_and_seal()
    jobs = [r for r in roster if r["family"] == "4G" and r["mode"] in ("marker", "text")]
    check(len(jobs) == 4 and len({(r["route"], r["mode"]) for r in jobs}) == 4, "subset")
    signatures = {}
    output = []
    for version, name, revision in TRIALS:
        a.q.VERSIONS[version] = name, revision
        binary = None
        for trial, root in [("primary", ROOT), ("repeat", base)]:
            dataset = root / name
            meta = json.loads((dataset / "manifest.json").read_text())
            expected = roster if trial == "primary" else jobs
            check(sorted(meta["keys"]) == sorted(row["key"] for row in expected), "wrong roster")
            if binary is None:
                binary = meta["binary"]
            check(binary and binary == meta["binary"], "binary changed")
            for row in jobs:
                key = row["key"]
                folder = a.q.validated(version, key, parent, root)
                receipt = json.loads((folder / "receipt.json").read_text())
                files = {str(p.relative_to(folder)) for p in folder.rglob("*") if p.is_file()}
                check(set(receipt["files"]) == files - {"receipt.json"}, "unsealed output")
                metrics, reference, ledger, bins, route = a.q.measurements(folder)
                deadline = metrics["deadline_us"]
                signature = ledger, bins, route, deadline
                check(signature == signatures.setdefault(key, signature) and route == row["route"],
                      "network or input schedule changed")
                ids = dict(key=key, family="4G", mode=row["mode"], route=route,
                           version=version, trial=trial)
                data = a.evidence(folder)
                hits = [ids | x for phase in range(16) for x in a.actions(folder, phase, data, deadline)]
                seen = {(x["phase"], x["action_id"], x["issued_us"]): x["latency_us"]
                        for x in hits if x["visible_us"] is not None}
                check(seen == reference and len(hits) == int(metrics["issued"]), "pixel ledger")
                check(Counter(x["status"] for x in hits)["timely"] == metrics["timely"], "on-time")
                scroll, = scrolling(hits)
                counts = estimates(folder) if version == "Q15" else {}
                output.append(dict(**ids, **{f: metrics.get(f) for f in FIELDS},
                                   **{"scroll_"+k: scroll[k] for k in (
                                       "issued", "timely", "late", "pixel_unknown", "overwritten",
                                       "max_consecutive_pixel_unknown", "visible_p95_us")},
                                   used=counts.get("used"), adjusted=counts.get("adjusted")))
    return output


if __name__ == "__main__":
    print(a.table(audit(Path(sys.argv[1]))), end="")
