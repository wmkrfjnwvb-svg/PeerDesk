"""Offline audit of pixel receipts for all issued actions in the 24-task roster.

Run beside four_way.py and the unpacked logs. The default pairs F1/U primary
with their separate reruns in duo-repeat-pair. Add primary builds using
--extra D=detail-24@73ea7c7558281b11bcf5306a5913cddcef3c272d --out NEW_DIR.
Times are trace-relative microseconds. accepted_us is the observer tick, not
an exact codec timestamp. The preferred frame is the first pixel receipt,
else first picked, decoded or accepted candidate, in that order. Scale is
per mille. A picked frame with unknown pixels never proves visibility.
"""
import argparse
from collections import Counter, defaultdict
import csv
import io
import json
from pathlib import Path
import re
import sys

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parent
sys.path.insert(0, str(ROOT))
import four_way as q
from four_way import check, parse, read

BASE = {
    "F1": ("coalesce-24", "be9355b0b5f662a4ea7d13c8dc8a13ed262d98bc"),
    "U": ("duo-24", "818ce7808dc9435142781aabd0fc72078b866ac2"),
}
STATES = ("timely", "late", "pixel_unknown", "overwritten", "no_offer",
          "not_accepted", "no_decode", "no_change", "not_injected", "end_pending")


def opt(v):
    if v in ("", "NA", "None"):
        return None
    return int(v.removeprefix("Some(").removesuffix(")"))


def unique(rows, key):
    out = {}
    for row in rows:
        i = int(row[key])
        check(i > 0 and i not in out, f"ambiguous {key} {i}")
        out[i] = row
    return out


def frame_clock(slot, phase):
    return ((16 * slot + phase) * 1_000_000 + 959) // 960


def evidence(folder):
    """Group all revisions still carrying an action, including later animation."""
    src = unique(read(folder / "sources.csv", ","), "scene")
    acted = unique((s for s in src.values() if s["action_id"]), "action_id")
    by_source = unique((s for s in src.values() if s["source"]), "source")
    offered, frames = defaultdict(list), defaultdict(list)
    receipt = 0
    for scene, row in src.items():
        if row["action_id"]:
            receipt = scene
        check(row["epoch"] == "1" and int(row["receipt"]) == receipt, "receipt history")
        if receipt and row["source"]:
            offered[receipt].append(int(row["source"]))
    accepted = unique(read(folder / "accepted.tsv"), "frame")
    for frame, row in accepted.items():
        s = by_source[int(row["source"])]
        check(int(s["generated_us"]) <= int(row["observed_us"]), "premature admission")
        frames[int(s["receipt"])].append(frame)

    rtc = list(read(folder / "rtc.tsv"))
    base, = [int(r["world_us"]) for r in rtc if r["event"] == "trace_start"]
    decoded, applied = {}, {}
    for row in rtc:
        at = int(row["world_us"]) - base
        if row["event"] == "applied":
            v = parse(row["value"])
            i = int(v["id"])
            check(i not in applied and row["host"] == "true", "duplicate injection")
            applied[i] = (at, v["moved"])
        if row["event"] == "decoded":
            v = parse(row["value"])
            f = int(v["frame"])
            check(f in accepted and f not in decoded and row["host"] == "false",
                  f"ambiguous decoder output {f}")
            source = int(accepted[f]["source"])
            check(source == opt(v["source"]) and int(by_source[source]["generated_us"]) <= at,
                  f"decode source or clock mismatch {f}")
            decoded[f] = at
    check(list(decoded.values()) == sorted(decoded.values()), "regressing decoder time")
    return src, acted, offered, frames, accepted, decoded, applied


def scanout(path, phase, src, accepted, decoded):
    """Verify selected frames, independently reconstruct the pixel action ledger."""
    picked, visible = {}, {}
    latest, superseded = 0, 0
    held = ("", "", "", "", "")
    for n, s in enumerate(read(path / "slots.csv", ",")):
        at = int(s["at_us"])
        check(int(s["slot"]) == n and at == frame_clock(n, phase)
              and int(s["phase_us"]) == frame_clock(0, phase), "display clock")
        check(int(s["superseded_total"]) >= superseded, "discard counter")
        superseded = int(s["superseded_total"])
        identity = tuple(s[k] for k in ("frame_id", "submitted_us", "sei_source",
                                         "scene", "generated_us"))
        check(s["mismatch"] == "0", "SEI contradicts pixels")
        if s["replaced"] == "0":
            check(identity == held and not s["action_id"], "changed on a held slot")
            continue
        held = identity
        f = int(s["frame_id"])
        check(f not in picked and s["replaced"] == "1" and int(s["submitted_us"]) == decoded[f]
              and decoded[f] <= at and accepted[f]["source"] == s["sei_source"],
              f"bad pick {f}")
        picked[f] = s
        expected = ""
        if s["scene"]:
            p = src[int(s["scene"])]
            check(p["source"] == s["sei_source"] and p["generated_us"] == s["generated_us"],
                  f"pixel source mismatch {f}")
            receipt = int(p["receipt"])
            if receipt > latest:
                latest = receipt
                expected = src[receipt]["action_id"]
                check(expected and int(expected) not in visible, "duplicate pixel receipt")
                visible[int(expected)] = f
        check(s["action_id"] == expected, f"pixel action mismatch {f}")
    return picked, visible, at, superseded


def actions(folder, phase, data, deadline):
    src, acted, offered, frames, accepted, decoded, applied = data
    path = folder / f"phase-{phase:02}"
    lines = (path / "timing.txt").read_text().splitlines()
    counts, = [parse(line) for line in lines if line.startswith("responses ")]
    check(int(counts["d_budget_us"]) + int(counts["unloaded_r_us"]) == deadline,
          "phase budget changed")
    inputs = unique((parse(line) for line in lines if line.startswith("action ")), "id")
    check(acted.keys() <= inputs.keys() and applied.keys() <= inputs.keys(), "unissued action")
    picked, visible, end, removed = scanout(path, phase, src, accepted, decoded)
    check(visible.keys() <= acted.keys(), "unlinked pixels")
    # Exact supersession requires a later decoder output actually picked.
    order = {f: j for j, f in enumerate(decoded)}
    last = max((order[f] for f in picked), default=-1)
    check(sum(order[f] < last and f not in picked for f in decoded) <= removed,
          "unexplained missing frame")
    for i, a in inputs.items():
        issued, injected, ack, changed, seen = (opt(a[k]) for k in (
            "issued_us", "injected_us", "ack_us", "changed_us", "visible_us"))
        due = issued + deadline
        check((injected is None) == (i not in applied) and (changed is None) == (i not in acted),
              f"action {i} injection/change disagreement")
        if injected is not None:
            check(issued <= injected <= applied[i][0] and
                  applied[i][1] == str(i in acted).lower(), f"injection chronology {i}")
        if ack is not None:
            check(ack >= issued, f"premature acknowledgement {i}")
        event = acted.get(i)
        scene = int(event["scene"]) if event else None
        if event:
            check(int(event["generated_us"]) == changed and injected <= changed and
                  all(event[k] == a[k] for k in ("seq", "kind", "issued_us", "injected_us")),
                  f"action {i} source disagreement")
        candidates = frames.get(scene, [])
        arrivals = [f for f in candidates if f in decoded]
        picks = [f for f in arrivals if f in picked]
        first_pick = min(picks, key=lambda f: int(picked[f]["slot"]), default=None)
        first_decode = min(arrivals, key=decoded.get, default=None)
        hit = visible.get(i)
        check((hit is None) == (seen is None), f"action {i} visible mismatch")
        if hit:
            check(hit in picks and changed <= seen == int(picked[hit]["at_us"]),
                  f"action {i} visible time")
            status = "timely" if seen <= due else "late"
        elif picks:
            check(not any(picked[f]["scene"] for f in picks), f"unexplained pixel {i}")
            status = "pixel_unknown"
        elif arrivals:
            status = "overwritten" if all(order[f] < last for f in arrivals) else "end_pending"
        elif candidates:
            status = "no_decode"
        elif offered.get(scene):
            status = "not_accepted"
        elif event:
            status = "no_offer"
        else:
            status = "not_injected" if injected is None else "no_change"
        f = hit or first_pick or first_decode or next(iter(candidates), None)
        ac = accepted.get(f, {})
        pick = picked.get(f, {})
        yield dict(phase=phase, phase_us=frame_clock(0, phase), action_id=i,
                   seq=a["seq"], kind=a["kind"], issued_us=issued, injected_us=injected,
                   ack_us=ack, changed_us=changed, deadline_us=deadline, due_us=due,
                   scene=scene, source=opt(ac.get("source", "")) or
                   next(iter(offered.get(scene, [])), None),
                   first_decode_us=decoded.get(first_decode),
                   first_pick_us=opt(picked.get(first_pick, {}).get("at_us", "")),
                   frame=f, scale=opt(ac.get("scale", "")), qp=opt(ac.get("qp", "")),
                   accepted_us=opt(ac.get("observed_us", "")), decoded_us=decoded.get(f),
                   picked_us=opt(pick.get("at_us", "")), visible_us=seen,
                   latency_us=seen-issued if seen is not None else None, status=status,
                   frame_class=ac.get("class"), au_bytes=opt(ac.get("au_bytes", "")),
                   budget_bytes=opt(ac.get("budget", "")), rate_bps=opt(ac.get("rate_bps", "")),
                   first_pick_frame=first_pick, picked_scene=opt(pick.get("scene", "")),
                   offered_sources=len(offered.get(scene, [])), accepted_frames=len(candidates),
                   decoded_frames=len(arrivals), picked_frames=len(picks), last_slot_us=end)


def table(rows):
    output = io.StringIO()
    writer = csv.DictWriter(output, list(rows[0]), delimiter="\t", lineterminator="\n")
    writer.writeheader()
    for row in rows:
        writer.writerow({k: "NA" if v is None else v for k, v in row.items()})
    return output.getvalue()


def audit(arms):
    roster, parent = q.roster_and_seal()
    signatures, binaries, seals = {}, {}, set()
    chains, summaries = [], []
    for trial, version, base, name, revision in arms:
        q.VERSIONS[version] = (name, revision)
        seal = q.sha(base / name / "manifest.json")
        check(seal not in seals, "same run supplied twice")
        seals.add(seal)
        manifest = json.loads((base / name / "manifest.json").read_text())
        check(sorted(manifest["keys"]) == sorted(r["key"] for r in roster), "roster differs")
        binary = manifest["binary"]
        check(binaries.setdefault(version, binary) == binary, "rerun binary changed")
        for sample in roster:
            key = sample["key"]
            folder = q.validated(version, key, parent, base)
            receipt = json.loads((folder / "receipt.json").read_text())
            files = {"metrics.tsv", "timing-all.txt", "rtc.tsv", "sources.csv", "accepted.tsv",
                     "network.tsv", "result.tsv", "run.txt", "input.world", "WEBRTC.lock"}
            files.update(f"phase-{i:02}/{f}" for i in range(16) for f in ("slots.csv", "timing.txt"))
            check(files <= receipt["files"].keys(), "unsealed evidence")
            values, reference, ledger, bins, route = q.measurements(folder)
            deadline = values["deadline_us"]
            signature = (ledger, bins, route, deadline)
            check(route == sample["route"] and signatures.setdefault(key, signature) == signature,
                  "different schedule, route, motion window, or budget")
            identity = {k: sample[k] for k in ("key", "family", "mode", "route")}
            identity.update(version=version, trial=trial)
            rows = []
            if sample["mode"] != "replay":
                data = evidence(folder)
                for phase in range(16):
                    rows.extend(actions(folder, phase, data, deadline))
            else:
                check(not ledger, "unexpected replay inputs")
            delays = {(r["phase"], r["action_id"], r["issued_us"]): r["latency_us"]
                      for r in rows if r["visible_us"] is not None}
            counts = Counter(r["status"] for r in rows)
            check(delays == reference and len(rows) == int(values["issued"])
                  and counts["timely"] == values["timely"], "aggregate mismatch")
            chains.extend(identity | r for r in rows)
            summaries.append(dict(**identity, revision=revision, binary=binary,
                                  receipt_sha256=q.sha(folder / "receipt.json"),
                                  deadline_us=deadline, issued=len(rows), visible=len(delays),
                                  visible_p95_us=q.p95(delays.values()),
                                  **{k: counts[k] for k in STATES},
                                  unknown_picked_in_budget=sum(r["status"] == "pixel_unknown" and
                                      r["picked_us"] <= r["due_us"] for r in rows)))
        print(trial, version, "validated", len(roster), "tasks", flush=True)
    return chains, summaries


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, default=ROOT)
    parser.add_argument("--extra", action="append", default=[], metavar="NAME=DIR@REVISION")
    args = parser.parse_args()
    arms = [(trial, version, root, *arm) for trial, root in
            [("primary", ROOT), ("repeat", ROOT / "duo-repeat-pair")]
            for version, arm in BASE.items()]
    for spec in args.extra:
        version, dataset = spec.split("=", 1)
        name, revision = dataset.rsplit("@", 1)
        check(version and all(a[1] != version for a in arms)
              and re.fullmatch("[a-f0-9]{40}", revision), "duplicate arm or invalid revision")
        arms.append(("primary", version, ROOT, name, revision))
    dest = ROOT / args.out
    outputs = [dest / f"action-{name}.tsv" for name in ("chain", "summary")]
    check(not any(f.exists() for f in outputs), "use --out NEW_DIR to preserve previous tables")
    tables = audit(arms)
    dest.mkdir(exist_ok=True, parents=True)
    for path, rows in zip(outputs, tables):
        with path.open("x", encoding="utf-8", newline="") as out:
            out.write(table(rows))
        print(path, len(rows), q.sha(path))


if __name__ == "__main__":
    main()
