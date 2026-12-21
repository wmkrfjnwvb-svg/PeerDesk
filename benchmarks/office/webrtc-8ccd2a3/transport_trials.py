"""Offline, same-key experiment comparison. No pass criteria are changed."""
import csv
import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import four_way as q
from change_pair import details
from startup_pair import first_display

ARMS = {
    "G": ("startup-24", "a925f402910c472314d5ecc363d9191952e5da40"),
    "H": ("slot-24", "8633ae4aa7cc910ddba65cb087275b30972f8cca"),
    "J": ("flex-24", "35ebf6841f4bf03c65773d35545f293464ae54b0"),
    "K": ("poll-24", "1ee011af2a3eb3fd4b9e5ed170c24952f0aa0455"),
    "L": ("buffer-24", "8b15e3550a349d416d878d6eea60aec99f686563"),
    "M": ("repair-24", "937f1c093e84a53f3bdf835f6765d4e22daba7ad"),
    "N": ("cwnd-24", "d85689ac8a2bf429d2907f0cc270a99e2ca59153"),
    "V": ("rebuffer-24", "8b15e3550a349d416d878d6eea60aec99f686563"),
    "P": ("pair-24", "b3314ebade75176acb16833ef60d8a3d83723891"),
}


def diagnose(folder, arm):
    # The submission time is the first observer tick, not an on-wire timestamp.
    rtc = list(q.read(folder / "rtc.tsv"))
    base = next(int(r["world_us"]) for r in rtc if r["event"] == "trace_start")
    stats = {r["host"]: q.parse(r["value"]) for r in rtc if r["event"] == "stats"}
    rx = stats["false"]
    tx = stats["true"]
    decoded = {}
    for row in rtc:
        if row["event"] == "decoded":
            r = q.parse(row["value"])
            decoded.setdefault(r["frame"], int(row["world_us"]) - base)
    result = {k:rx.get(k,"NA") for k in ("nacks_tx","pli_tx","fec_received","fec_payload_bytes")}
    result.update(rtx_sent=tx.get("rtx_sent","NA"), first_decoded=next(iter(decoded), "NA"),
                  early_idrs=0, early_bytes=0)
    flags = {r["event"] for r in q.read(folder/"playout.tsv") if r["value"] == "true"}
    result["negotiated_flexfec"] = {"flexfec_Offer","flexfec_Answer","fec_fr_Offer"} <= flags
    if arm in ("J", "M"):
        q.check(result["negotiated_flexfec"], "no matching offer, answer and repair association")
    result.update({k:tx.get(k,"NA") for k in ("repair_on","repair_off","repair_samples")})
    if arm == "M":
        q.check(int(result["repair_samples"]) > 0, "repair controller not invoked")
    first = {}
    for r in q.read(folder / "accepted.tsv"):
        first.setdefault(r["source"],(r["frame"],int(r["observed_us"])))
        if int(r["observed_us"]) < 100_000:
            result["early_idrs"] += r["class"] == "Key"
            result["early_bytes"] += int(r["au_bytes"])
    # Diagnostic links use source IDs only. Visible/timely always come from
    # the measured pixel-based action ledger in four_way.measurements.
    scroll = [r for r in q.read(folder/"sources.csv",",") if r["kind"]=="scrolling" and r["action_id"]]
    admitted = [(r,*first[r["source"]]) for r in scroll if r["source"] in first]
    arrived = [(frame,t) for _,frame,t in admitted if frame in decoded]
    before = [t-int(r["generated_us"]) for r,_,t in admitted]
    after = [decoded[f]-t for f,t in arrived]
    q.check(all(t >= 0 for t in before), "frame was accepted before source generation")
    result.update(scroll_generated=len(scroll), scroll_accepted=len(admitted),
                  scroll_first_frames_decoded=len(arrived), scroll_submit_p95_us=q.p95(before),
                  scroll_submit_gt20ms=sum(t>20_000 for t in before),
                  scroll_accept_to_decode_p95_us=q.p95(after))
    windows = [q.parse(line) for line in (folder/"phase-00/timing.txt").read_text().splitlines()
               if line.startswith("motion index=")]
    if [(w["start_us"], w["end_us"]) for w in windows] == [
        ("4000000", "6000000"), ("7000000", "9000000")]:
        # Compare the second motion window (video) independently. Match the
        # original source to its first accepted frame, then to the decoder.
        ids = [r["source"] for r in q.read(folder/"sources.csv", ",")
               if 7_000_000 <= int(r["generated_us"]) < 9_000_000]
        frames = [first[i] for i in ids if i in first]
        delivered = [(decoded[f],t) for f,t in frames if f in decoded]
        times = sorted(t for t,_ in delivered)
        gaps = [b-a for a,b in zip(times,times[1:])]
        counts = []
        steady = []
        display_wait = []
        eventual = 0
        frame_ids = {frame for frame,_ in frames}
        for phase in range(16):
            path = folder / f"phase-{phase:02}"
            window = next(q.parse(line) for line in (path/"timing.txt").read_text().splitlines()
                          if line.startswith("motion index=1 "))
            counts.append(int(window["fresh"]))
            steady.append(float(window["steady_fps"]))
            for r in q.read(path/"slots.csv", ","):
                if (r["replaced"]=="1" and r["frame_id"] in decoded
                        and r["frame_id"] in frame_ids):
                    display_wait.append(int(r["at_us"]) - decoded[r["frame_id"]])
                    eventual += int(r["fresh"] == "1")
        q.check(all(t >= 0 for t in display_wait), "display before decoded frame")
        result.update(video_sources=len(ids), video_accepted=len(frames),
                      video_decoded=len(delivered), video_avg_fresh=sum(counts)/16,
                      video_first_frame_eventual_fresh=eventual/16,
                      video_avg_steady_fps=round(sum(steady)/16,3),
                      video_submit_decode_p95_us=q.p95([t-s for t,s in delivered]),
                      video_decode_display_p95_us=q.p95(display_wait),
                      video_short_decode_gaps=sum(g < 16_667 for g in gaps),
                      video_longest_decode_gap_us=max(gaps,default="NA"))
    return result


def write_table(name, result):
    names = list(dict.fromkeys(k for row in result for k in row))
    with (q.ROOT / name).open("w",encoding="utf-8",newline="") as f:
        w = csv.DictWriter(f, fieldnames=names, delimiter="\t", restval="NA", lineterminator="\n")
        w.writeheader()
        w.writerows(result)


def run(base, output, arms, roster, seal):
    q.VERSIONS = {k:ARMS[k] for k in arms}
    result = []
    for name, revision in q.VERSIONS.values():
        manifest = json.loads((base/name/"manifest.json").read_text())
        q.check(manifest["keys"] == [r["key"] for r in roster], "task sequence changed")
        q.check(manifest["revision"] == revision, "commit changed")
        if base != q.ROOT:
            original = json.loads((q.ROOT/name/"manifest.json").read_text())
            q.check(manifest["binary"] == original["binary"], "repeat binary changed")
    for sample in roster:
        for entry in q.compare(sample,seal,base):
            arm = entry["version"]
            folder = base / ARMS[arm][0] / "runs" / sample["key"]
            entry.update(details(folder))
            entry.update(first_display(folder))
            entry.update(q.evidence(folder))
            entry.update(diagnose(folder,arm))
            result.append(entry)
    write_table(output,result)
    print(output, len(result), "verified runs")
    for arm in arms:
        samples = [r for r in result if r["version"] == arm]
        wan = [r for r in samples if r["mode"]=="marker" and r["family"]!="other"]
        text = [r for r in samples if r["mode"]=="text" and r["family"]!="other"]
        print(arm,"passed",sum(r["verdict"]=="pass" for r in samples),"/",len(samples),
              "WAN timely, visible, issued",*[sum(int(r[k]) for r in wan) for k in ("timely","visible","issued")],
              "scored errors/digits",*[sum(int(r[k]) for r in text) for k in ("critical_errors_1000000","critical_digits_1000000")])


def product(roster):
    # A predates the encoded-byte observer. Report only measured transport.
    result = []
    for sample in roster:
        if sample["mode"] != "marker":
            continue
        folder = q.ROOT/"first24"/"runs"/sample["key"]
        receipt = json.loads((folder/"receipt.json").read_text())
        for path, digest in receipt["files"].items():
            q.check(q.sha(folder / path) == digest, "modified product evidence")
        measured = q.parse((folder/"timing-all.txt").read_text())
        for key in ("issued", "visible", "visible_p95_us", "steady_fps", "gap_p95_us", "gap_p99_us"):
            q.check(measured[key] == sample[key], "product sample mismatch: " + key)
        q.check(next(q.read(folder/"result.tsv"))["status"] == sample["status"], "product verdict mismatch")
        stats = list(q.read(folder/"metrics.tsv"))
        q.check([int(r["phase"]) for r in stats] == list(range(16)), "incomplete product phases")
        budgets = {int(r["r_us_initial"])+80000 for r in stats}
        q.check(len(budgets)==1, "inconsistent phase deadline")
        budget = budgets.pop()
        delays = []
        issued = 0
        for i in range(16):
            phase = folder/f"phase-{i:02}"
            actions = [q.parse(line) for line in (phase/"timing.txt").read_text().splitlines()
                       if line.startswith("action ")]
            pixels = {}
            for r in q.read(phase/"slots.csv", ","):
                if r["action_id"]:
                    q.check(r["action_id"] not in pixels, "duplicate visible action")
                    pixels[r["action_id"]] = r["at_us"]
            q.check(pixels == {a["id"]:a["visible_us"] for a in actions
                               if a["visible_us"] != "NA"}, "pixel ledger mismatch")
            issued += len(actions)
            delays.extend(int(pixels[a["id"]])-int(a["issued_us"]) for a in actions
                          if a["id"] in pixels)
        q.check(len(delays)==int(sample["visible"]) and issued==int(sample["issued"])
                and abs(q.p95(delays)-int(sample["visible_p95_us"])) <= 1, "mismatched product latency")
        rows = list(q.read(folder/"rtc.tsv"))
        epoch = next(int(r["world_us"]) for r in rows if r["event"]=="trace_start")
        tx = {int(r["world_us"])-epoch:int(q.parse(r["value"])["tx_bytes"]) for r in rows
              if r["host"]=="true" and r["event"]=="stats"}
        windows = [q.parse(line) for line in (folder/"phase-00/timing.txt").read_text().splitlines()
                   if line.startswith("motion index=")]
        rates = [(tx[t+1000000]-tx[t])*8 for t in tx if t+1000000 in tx and
                 any(int(w["start_us"])<=t and t+1000000<=int(w["end_us"]) for w in windows)]
        q.check(rates and min(rates)>=0, "invalid transport accounting")
        entry = {k:sample[k] for k in ("key","family","route","issued","visible","visible_p95_us",
                                       "steady_fps","gap_p95_us","gap_p99_us","status")}
        entry.update(deadline_us=budget, timely=sum(d<=budget for d in delays),
                     transport_bps=round(sum(rates)/len(rates)))
        result.append(entry)
    write_table("product-marker.tsv", result)


if __name__ == "__main__":
    roster,seal = q.roster_and_seal()
    product(roster)
    run(q.ROOT,"transport-trials.tsv","GHJKLMNVP",roster,seal)
    run(q.ROOT/"transport-repeat","transport-repeat.tsv","KL",roster,seal)
