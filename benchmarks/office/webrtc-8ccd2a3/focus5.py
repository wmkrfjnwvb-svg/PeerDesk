"""Compare fixed full size and probing. Extract the 60 Hz runs before use."""
import csv
from collections import defaultdict
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import office60 as metrics
from compare_playout import read, parse, p95


def sustained(series, end, limit):
    # Step function, coalescing reports with identical timestamps first.
    start = None
    for t, bps in sorted(series.items()):
        if start is not None and t - start >= 500000:
            return start
        if bps < limit:
            start = None
        elif start is None:
            start = max(0, t)
    return start if start is not None and end - start >= 500000 else "NA"


def detail(path, budget):
    rtc = list(read(path/"rtc.tsv"))
    zero = next(int(r["world_us"]) for r in rtc if r["event"]=="trace_start")
    stats = {int(r["world_us"])-zero:parse(r["value"]) for r in rtc
             if r["event"]=="stats" and r["host"]=="true"}
    targets, probes = {}, defaultdict(list)
    for line in read(path/"wire.tsv"):
        if line["host"] != "true":
            continue
        event = parse(line["value"])
        t = int(line["world_us"]) - zero
        if event.get("sim_wire") == "bwe_loss":
            targets[t] = int(event["target_bps"])
        if event.get("sim_wire")=="tx" and int(event["probe"])>=0:
            probes[int(event["probe"])].append((t, int(event["payload"])+int(event["pad"])))
    frames = list(read(path/"accepted.tsv"))
    allocations = {int(f["observed_us"]):int(f["rate_bps"][5:-1]) for f in frames
                   if f["rate_bps"].startswith("Some(")}
    timing = [parse(x) for x in (path/"phase-00/timing.txt").read_text().splitlines() if x.startswith("action ")]
    end = max(stats)
    threshold = 2 * ((1868*1166*650000+999999)//1000000)
    d = dict(threshold_bps=threshold, gcc_500ms_us=sustained(targets,end,threshold),
             allocation_500ms_us=sustained(allocations,max(allocations),threshold),
             gcc_4Mbps_us=sustained(targets,end,4000000),
             gcc_10Mbps_us=sustained(targets,end,10000000),
             first_idr_bytes=frames[0]["au_bytes"],
             key_bytes=sum(int(f["au_bytes"]) for f in frames if f["class"]=="Key"),
             half_count=sum(f["size"]=="Some((1120, 700))" for f in frames),
             other_size_count=sum(f["size"]!="Some((2240, 1400))" for f in frames))
    for k in ("text_controllers","text_requests","text_clusters"):
        d[k] = stats[end].get(k,"NA")
    d["probe_tx_id_time_us_packets_bytes"] = ",".join(
        f"{n}/{min(x[0] for x in packets)}/{len(packets)}/{sum(x[1] for x in packets)}"
        for n, packets in sorted(probes.items()))
    for i in (1,2,3,5,8,10):
        s = stats[i*1000000]
        d[f"available_{i}s"] = s.get("available_bps","NA")
        d[f"sent_bytes_{i}s"] = int(s["tx_bytes"])-int(stats[0]["tx_bytes"])
    check = int(next(parse(x) for x in (path/"phase-00/timing.txt").read_text().splitlines()
                      if x.startswith("responses "))["d_budget_us"])+int(next(read(path/"metrics.tsv"))["r_us_initial"])
    if check != budget:
        raise ValueError("phase and initial path disagree")
    times = []
    for p in range(16):
        for x in (path/f"phase-{p:02}"/"timing.txt").read_text().splitlines():
            if x.startswith("action "):
                r = parse(x)
                times.append((int(r["issued_us"]), int(r["visible_us"])-int(r["issued_us"]) if r["visible_us"]!="NA" else None))
    for tag, a, b in (("first",int(timing[0]["issued_us"]),int(timing[0]["issued_us"])+1),("early",0,5000000),
                      ("start",0,2000000), ("motion2to5",2000000,5000000),
                      ("motion5to8",5000000,8000000), ("late",5000000,end)):
        ds = [delay for t,delay in times if a<=t<b]
        visible = [i for i in ds if i is not None]
        d[tag+"_issued"], d[tag+"_visible"] = len(ds), len(visible)
        d[tag+"_timely"] = sum(i<=budget for i in visible)
        d[tag+"_p95_us"] = p95(visible) if visible else "NA"
    d["last_seen"] = int(parse((path/"timing-all.txt").read_text())["last_seen"])
    d["last_targets"] = int(parse((path/"timing-all.txt").read_text())["last_targets"])
    return d


def main():
    root = Path(sys.argv[1])
    rows = []
    for case, mode in (("brief","marker"), ("brief","text"), ("gap","marker"), ("low","marker")):
        original = None
        for v in [a for a in sys.argv[2:] if a!="--partial"] or ["J3","E5","F5","G6","G7"]:
            folder = "office2-early-" + v.lower() if (case,mode)==("brief","marker") else "focus5-" + v.lower()
            path = root/folder/(case+"-"+mode)
            if not (path/"result.tsv").exists() and "--partial" in sys.argv:
                continue
            metrics.ARMS[v] = (v.lower(),v.lower())
            r, actions = metrics.summary(root, v, case, mode, run=root/folder, fixtures="focus5-fixtures")
            if original is not None and original!=actions:
                raise ValueError("action mismatch")
            original = actions
            r.update(detail(path, r["deadline_us"]))
            rows.append(r)
    printer = csv.DictWriter(sys.stdout,rows[0].keys(),delimiter="\t",lineterminator="\n")
    printer.writeheader()
    printer.writerows(rows)


if __name__ == "__main__":
    main()
