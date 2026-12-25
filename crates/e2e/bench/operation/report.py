"""Summarize operation_replay stdout. Times are microseconds, percentiles nearest rank."""
import csv
from collections import Counter
from math import ceil
from pathlib import Path
import sys

EVIDENCE = Path(__file__).resolve().parents[4] / "docs/research/network-planner-p0/evidence"


def number(s):
    return int(s) if s.isdecimal() else s


def load(path):
    with path.open(encoding="utf-8") as stream:
        return [{k: number(v) for k, v in row.items()} for row in csv.DictReader(stream)]


def quantile(values, p):
    return sorted(values)[ceil(len(values) * p / 100) - 1] if values else ""


def first_over_budget(ops, stages, target):
    """Charge each elapsed interval once. An operation crosses the target at most once."""
    counts = dict.fromkeys((*stages, "within"), 0)
    for row in ops:
        elapsed = 0
        for stage, duration in stages.items():
            us = duration(row)
            if us < 0:
                raise ValueError(f"negative {stage} for {row['session']} {row['frame']}")
            elapsed += us
            if elapsed > target:
                counts[stage] += 1
                break
        else:
            counts["within"] += 1
    return counts


def summarize(session, subset, ops):
    primary = [x for x in ops if x["primary"]]
    tested = [x for x in primary if x["first"]]
    starts = Counter(x["first"] for x in tested)
    waits = [x["new_wait"] for x in tested if x["new_wait"] != ""]
    earlier = [x for x in tested if x["cold_wait"] != "" and x["new_wait"] != ""
               and x["cold_wait"] < x["new_wait"]]

    def error(k):
        return [abs(x[k]-x["dispatch"]) for x in tested if x[k] != ""]
    out = dict(session=session, subset=subset, n=len(ops), frames=len(primary),
               within75=sum(x["total"] <= 75000 for x in ops),
               gt200=sum(x["total"] > 200000 for x in ops),
               over2budget=sum(x["size"] > 2*x["budget"] for x in primary),
               no_output=sum(x["empty"] for x in primary),
               tested=len(tested), comparisons=sum(x["checks"] for x in tested),
               start=starts["Start"], busy=starts["Encoding"], cadence=starts["Cadence"],
               network=sum(v for k, v in starts.items() if k.startswith("Network(")),
               unresolved=len(tested)-len(waits), different=sum(x["diff_step"] != "" for x in tested),
               at_most20=sum(x["prior_fps"] <= 20 for x in primary),
               cold_error95=quantile(error("cold_wait"),95), history_error95=quantile(error("new_wait"),95),
               cold_error_mean=round(sum(error("cold_wait"))/len(error("cold_wait"))) if error("cold_wait") else "",
               history_error_mean=round(sum(error("new_wait"))/len(error("new_wait"))) if error("new_wait") else "",
               modeled_wait95=quantile(waits, 95),
               actual_subset_wait95=quantile([x["dispatch"] for x in tested], 95),
               change_risk=sum(x["change_clock"] > 75000 for x in primary),
               operation_risk=sum(x["operation_clock"] > 75000 for x in primary),
               risk_before_dispatch=sum(x["rtt"]+x["change"] > 75000 for x in primary))
    out.update(dispatch_gt16=sum(x["dispatch"] > 16000 for x in primary),
               gt16_low_fps=sum(x["dispatch"] > 16000 and x["prior_fps"] <= 20 for x in primary),
               earlier_after_reset=len(earlier),
               reset_reduces_budget=sum(x["cold_grant"] < x["new_grant"] for x in earlier),
               reset_over_budget=sum(x["cold_grant"] < x["size"] <= x["new_grant"] for x in earlier),
               reset_over_2x=sum(2*x["cold_grant"] < x["size"] <= 2*x["new_grant"] for x in earlier))
    for k in ("total", "pre", "change", "dispatch", "post", "decode",
              "zero_dispatch", "zero_dispatch_post", "zero_decode"):
        v = [x[k] for x in ops]
        out[k+"_50"] = quantile(v, 50)
        out[k+"_95"] = quantile(v, 95)
        out[k+"_gt60"] = sum(n > 60_000 for n in v)
        out[k+"_gt75"] = sum(n > 75000 for n in v)
    # One clock at the controller. Never add host stamps to this complete timeline.
    receiver = {
        "pre": lambda x: x["pre"],
        "assembly": lambda x: x["assembly"],
        "queue": lambda x: x["queue"],
        "decode": lambda x: x["decode"],
        "handoff_present": lambda x: x["post"] - x["assembly"] - x["queue"] - x["decode"],
    }
    # Separate retrospective estimate per output, using only the oldest input of a batch.
    # The window RTT proxies both directions. It is not the measured time to first packet.
    host = {
        "rtt": lambda x: x["rtt"],
        "change": lambda x: x["change"],
        "dispatch": lambda x: x["dispatch"],
        "encode": lambda x: x["stamp_encode"],
        "post": lambda x: x["post"],
    }
    # Leave the archived 75 ms field names intact. The current gate always uses 60 ms.
    for target, suffix in ((75_000, ""), (60_000, "60")):
        actual = first_over_budget(ops, receiver, target)
        estimate = first_over_budget(primary, host, target)
        if actual["within"] != sum(x["total"] <= target for x in ops):
            raise ValueError(f"{session} inconsistent receiver budget")
        for prefix, counts in (("actual", actual), ("estimate", estimate)):
            out.update({f"{prefix}{suffix}_{key}": count for key, count in counts.items()})
    out["gate60"] = "pass" if ops and out["total_95"] <= 60_000 else "fail"
    # Same-frame pairs, never a sum of independent percentiles. Suppress everything
    # outside the named intervals to see which stages alone exhaust the target.
    for label, fields in (
        ("rtt_change", ("rtt", "change")),
        ("rtt_codecs", ("rtt", "stamp_encode", "decode")),
        ("rtt_change_codecs", ("rtt", "change", "stamp_encode", "decode")),
    ):
        costs = [sum(x[k] for k in fields) for x in primary]
        out[label+"_50"] = quantile(costs, 50)
        out[label+"_95"] = quantile(costs, 95)
        out[label+"_gt60"] = sum(us > 60_000 for us in costs)
        out[label+"_gt75"] = sum(us > 75_000 for us in costs)
    if out["rtt_change_gt75"] != out["risk_before_dispatch"]:
        raise ValueError(f"{session} inconsistent capture budget")
    return out


def verify_percentiles(rows):
    """Cross-check against the independent 25 December extraction, before grouping."""
    sessions = {x["session"] for x in rows}
    for ref in load(EVIDENCE / "t13-ops.csv"):
        group = set(ref["group"].split())
        subset = ref["subset"]
        if not group <= sessions or subset not in ("all", "near", "near_small", "near_larger"):
            continue
        sample = [x for x in rows if x["session"] in group]
        if subset.startswith("near"):
            sample = [x for x in sample if 35000 <= x["rtt"] <= 45000]
        if subset == "near_small":
            sample = [x for x in sample if x["size"] <= 16384]
        if subset == "near_larger":
            sample = [x for x in sample if x["size"] > 16384]
        frames = {(x["session"], x["frame"]) for x in sample}
        if len(sample) != ref["n"] or len(frames) != ref["unique_frames"]:
            raise ValueError(f"{group} {subset} count mismatch")
        for stage in ("total", "pre", "change", "dispatch", "post", "assembly", "decode"):
            for p in (50, 95):
                if quantile([x[stage] for x in sample], p) != ref[f"{stage}_{p}_us"]:
                    raise ValueError(f"{group} {subset} {stage} P{p} mismatch")


def analyze(rows):
    verify_percentiles(rows)
    # Verify the denominator independently. Never drop rows for missing previous jobs.
    guards = {x["test"]: x for x in load(EVIDENCE / "t10-winmac-media.csv")}
    for session in dict.fromkeys(x["session"] for x in rows):
        ops = [x for x in rows if x["session"] == session]
        if len(ops) != guards[session]["response"]:
            raise ValueError(f"{session} incomplete response set")
        if len({x["frame"] for x in ops}) != sum(x["primary"] for x in ops):
            raise ValueError(f"{session} frame count mismatch")
        if session in ("N1", "N2"):
            reference = [x for x in load(EVIDENCE / "t13-response.csv") if x["test"] == session]
            for a, b in zip(ops, reference, strict=True):
                for k in ("frame", "total", "rtt", "pre", "post", "dispatch", "change", "decode", "queue", "assembly"):
                    if a[k] != b[k]:
                        raise ValueError(f"{session} frame {a['frame']} mismatch {k}")
        near = [x for x in ops if 35000 <= x["rtt"] <= 45000]
        for name, group in (("all", ops), ("near", near),
                            ("near_small", [x for x in near if x["size"] <= 16384]),
                            ("near_large", [x for x in near if x["size"] > 16384])):
            if group:
                yield summarize(session, name, group)


if __name__ == "__main__":
    reports = list(analyze(load(Path(sys.argv[1]))))
    writer = csv.DictWriter(sys.stdout, reports[0].keys(), lineterminator="\n")
    writer.writeheader()
    writer.writerows(reports)
