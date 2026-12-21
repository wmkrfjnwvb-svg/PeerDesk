"""Separate provably overdue actions before link service from errors after it.

This analysis never modifies result.tsv, gates or the denominator. Only a
verified initial zero-capacity interval on an obligatory segment counts.
"""
import csv
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import four_way as q


def blocked_until(folder):
    world = dict(line.split(" ", 1) for line in (folder / "input.world").read_text().splitlines()
                 if " " in line and not line.startswith("#"))
    q.check(world["seg_steps"] == world["seg_routes"] == "0", "dynamic route or step")
    profile = q.parse(world["seg.b-egress.fwd"])["capacity"]
    q.check(profile.startswith("trace:repeat:"), "expected a repeating downlink trace")
    prefix = 0
    for slot in profile.split(":", 2)[2].split(","):
        duration, rate = map(int, slot.split("@"))
        if rate:
            return prefix
        prefix += duration
    raise ValueError("unbounded blackout")


def analyze(folder, route, run):
    until = blocked_until(folder)
    q.check(until > 0, "missing initial outage")
    rows = list(q.read(folder / "metrics.tsv"))
    q.check([int(r["phase"]) for r in rows] == list(range(16)), "missing or reordered phase")
    routes = {int(r["route"]) for r in q.read(folder / "network.tsv") if int(r["wire_bytes"])}
    q.check(routes == ({0, 1} if route == "direct" else {2, 3, 4, 5}), "unexpected path")
    verdict = next(q.read(folder / "result.tsv"))
    for i, row in enumerate(rows):
        path = folder / f"phase-{i:02}"
        actions = [q.parse(line) for line in (path / "timing.txt").read_text().splitlines()
                   if line.startswith("action ")]
        limit = int(row["r_us_initial"]) + 80_000
        forced = [a for a in actions if int(a["issued_us"]) + limit < until]
        after = [a for a in actions if int(a["issued_us"]) >= until]
        during = [a for a in actions if int(a["issued_us"]) < until]
        for action in actions:
            q.check(action["visible_us"] == "NA" or int(action["visible_us"]) >= until,
                    "response before path service")
        def delays(events):
            return [int(a["visible_us"]) - int(a["issued_us"]) for a in events if a["visible_us"] != "NA"]
        def timely(events):
            return sum(t <= limit for t in delays(events))
        allowance = len(actions)//20
        q.check(len(forced) > allowance and row["input"] == "Some(false)" and verdict["status"] == "fail",
                "re-evaluate the input bound")
        yield dict(run=run, route=route, phase=i, outage_us=until, deadline_us=limit, issued=len(actions),
                   max_allowed_late=allowance, forced_late=len(forced), timely=timely(actions),
                   during=len(during), during_timely=timely(during), after=len(after), after_timely=timely(after),
                   after_visible=len(delays(after)), after_visible_p95_us=q.p95(delays(after)),
                   after_injected_p95_us=q.p95([int(a["injected_us"]) - int(a["issued_us"]) for a in after
                                               if a["injected_us"] != "NA"]),
                   after_ack_p95_us=q.p95([int(a["ack_us"]) - int(a["issued_us"]) for a in after
                                          if a["ack_us"] != "NA"]))


def main():
    roster, seal = q.roster_and_seal()
    q.VERSIONS = {"G": ("startup-24", "a925f402910c472314d5ecc363d9191952e5da40")}
    results = []
    for run, root in (("first", q.ROOT), ("repeat", q.ROOT / "startup-repeat")):
        for row in roster:
            if row["name"] != "a3/5gophers-walking/0" or row["mode"] != "marker":
                continue
            folder = q.validated("G", row["key"], seal, root)
            results.extend(analyze(folder, row["route"], run))
    expected = {(name, route, phase) for name in ("first", "repeat")
                for route in ("direct", "relay") for phase in range(16)}
    q.check(len(results) == len(expected) and
            {(r["run"], r["route"], r["phase"]) for r in results} == expected, "missing phase or path")
    with (q.ROOT / "outage.tsv").open("w", newline="", encoding="utf-8") as stream:
        writer = csv.DictWriter(stream, fieldnames=list(results[0]), delimiter="\t", lineterminator="\n")
        writer.writeheader()
        writer.writerows(results)
    for run in ("first", "repeat"):
        for route in ("direct", "relay"):
            subset = [r for r in results if (r["run"],r["route"]) == (run,route)]
            print(run, route, {k:sum(r[k] for r in subset) for k in ("issued","forced_late","timely",
                  "during","during_timely","after","after_timely","after_visible")})


if __name__ == "__main__":
    main()
