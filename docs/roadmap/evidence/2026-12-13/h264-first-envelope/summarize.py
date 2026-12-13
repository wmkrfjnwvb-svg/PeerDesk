import csv
import sys
from pathlib import Path

p = Path(sys.argv[1])
def read(name):
    with (p / name).open() as f:
        return list(csv.DictReader(f))

def put(name, keys, rows):
    with (p / name).open("w") as f:
        w = csv.writer(f, lineterminator="\n")
        w.writerow(keys.split())
        w.writerows(rows)

def ceildiv(n, d):
    return -(-n // d)

def limits(wire):
    start, transition, end = 291732, 1033323, 3000000 - 90000 - 50013
    need = 8_000_000 * wire
    first = (transition - start) * 700000
    second = (end - transition) * 1000000
    ideal = 140013 + (start + ceildiv(need, 700000) if need <= first else transition + ceildiv(need-first, 1000000))
    release = end - ceildiv(need, 1000000) if need <= second else transition - ceildiv(need - second, 700000)
    return ideal, release, release-133332

def budgets():
    rows = [r for r in read("entropy.csv") if r["task"] == "sweep"]
    for seed, action, mode in dict.fromkeys((r["seed"], r["action"], r["mode"]) for r in rows):
        for gate in (36, 38):
            choices = [r for r in rows if (r["seed"], r["action"], r["mode"]) == (seed, action, mode) and float(r["db"]) >= gate]
            if not choices:
                yield [seed, action, mode, gate] + ["NA"]*7
                continue
            best = min(choices, key=lambda r: int(r["wire"]))
            yield [seed, action, mode, gate, best["qp"], best["db"], best["payload"], best["wire"], *limits(int(best["wire"]))]

def paths():
    for name in "modest bounce rise fall narrow early late type 1000000 weak loss batches".split():
        for mode in ("low", "main"):
            folder = Path(mode + "-" + name)
            debug = read(folder/"debug.csv")
            first = next((r["at_us"] for r in debug if r["event"]=="receive" and "assembled=1 " in r["detail"]), "NA")
            frames = read(folder/"frames.csv")
            f = frames[0]
            wire = sum(int(r["wire_bytes"]) for r in read(folder/"pacing.csv"))
            yield [name, mode, *(f[k] for k in "captured_us encoded_us qp payload_bytes first_send_us last_send_us media_bytes parity_bytes retry_bytes queue_dropped link_lost".split()), first, f["shown_us"], f["luma_psnr_db"], wire, sum(r["shown_us"]!="NA" for r in frames)]

put("budget.csv", "seed action mode min_db qp db payload wire ideal_show_us latest_release_us max_job_us", budgets())
put("paths.csv", "path mode capture_us publish_us qp payload first_send_us last_send_us media parity retries dropped loss assembled_us shown_us db session_wire shown", paths())

def service():
    for mode in ("low","main"):
        path = Path(mode+"-modest")
        arrivals = {int(r["seq"]): int(r["arrived_us"]) for r in read(path/"arrivals.csv")}
        idle = old = wire = 0
        end = 291732
        frame = read(path/"frames.csv")[0]
        first_gap = None
        for row in read(path/"pacing.csv"):
            if row["frame"]!="1":
                break
            sent, size = int(row["at_us"]), int(row["wire_bytes"])
            rate = 700000 if sent < 1033323 else 1000000
            wire += size
            old += int(rate==700000)
            if sent>end:
                idle += sent-end
                first_gap = first_gap or (row["seq"], end, sent)
            end = max(end,sent) + size*8000000//rate
            received = arrivals[int(row["seq"])]
            assert 90000 <= received-end <= 93000
        assert wire==int(frame["media_bytes"]) and frame["retry_bytes"]=="0"
        ideal = limits(wire)[0]
        yield [mode,old,*first_gap,ideal,end-idle-ideal+140013,idle,end,received-end-90000,int(frame["shown_us"])-received-50013,frame["shown_us"]]

put("service.csv", "mode old_packets first_gap_seq from_us to_us ideal_us old_rate_cost_us idle_us complete_us jitter_us extra_decode_us shown_us", service())
