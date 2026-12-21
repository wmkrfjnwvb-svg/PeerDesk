"""Paired desktop preview comparison. Uses only common raw fields and the first 24 fixed tasks. Derived from four_way.py."""
from pathlib import Path
import csv
import hashlib
import json
import math
import statistics

ROOT = Path(__file__).resolve().parent


def read(file, delim="\t"):
    with file.open(encoding="utf-8", newline="") as stream:
        yield from csv.DictReader(stream, delimiter=delim)


def parse(text):
    return dict(token.split("=", 1) for token in text.split() if "=" in token)


def check(ok, message):
    if not ok:
        raise ValueError(message)


def p95(values):
    return sorted(values)[math.ceil(.95 * len(values)) - 1] if values else "NA"


def evidence(folder):
    rtc = list(read(folder / "rtc.tsv"))
    results = [parse(e["value"]) for e in rtc if e["event"] == "decoded"]
    decoded = {int(r["rtp"]) for r in results}
    check(len(results) == len(decoded), "non-unique decoded timestamps")
    report = list(read(folder / "playout.tsv"))
    negotiated = {r["event"] for r in report if r["value"] == "true"}
    observations = [parse(r["value"]) for r in report if r["event"] == "decode"]
    received = {int(r["sim_playout"]) for r in observations}
    check(len(received) == len(observations), "duplicate observations")
    check(decoded <= received, "decoded picture without matching playout observation")
    explicit = {int(r["sim_playout"]) for r in observations
                if r["min_ms"] == "0" and r["max_ms"] == "20"}
    immediate = {int(r["sim_playout"]) for r in observations if r["render_ms"] == "0"}
    activated = {"Offer","Answer"} <= negotiated and bool(decoded & explicit)
    subsequent = set()
    for r in observations:
        stamp = int(r["sim_playout"])
        if (subsequent or stamp in explicit) and stamp in decoded:
            subsequent.add(stamp)
    return dict(extension_on_output=activated, after_hint=len(subsequent),
                immediate_after_hint=len(subsequent & immediate), ext_offer="Offer" in negotiated, ext_answer="Answer" in negotiated,
                incoming_hints=len(explicit), hints_on_output=len(decoded & explicit),
                decoded=len(decoded), zero_render_outputs=len(decoded & immediate),
                rejected=sum(r["value"] == "sim_decode_rejected=1" for r in rtc))


def measurements(folder):
    timed = parse((folder / "timing-all.txt").read_text())
    protocol = list(read(folder / "metrics.tsv"))
    check([int(r["phase"]) for r in protocol] == list(range(16)), "incomplete scanout")
    limits = [int(r["r_us_initial"]) + 80_000 for r in protocol]
    check(len(set(limits)) == 1, "inconsistent path reference")
    deadline = limits[0]
    ledger = None
    delays = {}
    source_times = {int(r["action_id"]):int(r["issued_us"]) for r in read(folder / "sources.csv", ",")
                    if r["action_id"]}
    for phase in range(16):
        path = folder / f"phase-{phase:02}"
        actions = [parse(line) for line in (path / "timing.txt").read_text().splitlines()
                   if line.startswith("action ")]
        schedule = [(int(r["id"]), int(r["seq"]), r["kind"], int(r["issued_us"])) for r in actions]
        if ledger is None:
            ledger = schedule
        check(ledger == schedule and len(schedule)*16 == int(timed["issued"]), "issued schedule mismatch")
        check([i[0] for i in schedule] == list(range(1,len(schedule)+1)), "action order")
        if not actions:
            continue
        visible = {}
        for row in read(path / "slots.csv", ","):
            if row["action_id"]:
                action = int(row["action_id"])
                check(action not in visible, "duplicate display receipt")
                visible[action] = int(row["at_us"])
        check(visible == {int(r["id"]): int(r["visible_us"]) for r in actions if r["visible_us"] != "NA"},
              "timing and display differ")
        for action, at in visible.items():
            issued = source_times[action]
            check(schedule[action-1][-1] == issued and at >= issued, "source timeline mismatch")
            delays[(phase, action, issued)] = at - issued
    check(len(delays) == int(timed["visible"]), "coverage mismatch")
    if delays:
        check(abs(p95(delays.values()) - int(timed["visible_p95_us"])) <= 1, "p95 mismatch")
    rtc = list(read(folder / "rtc.tsv"))
    origin = next(int(r["world_us"]) for r in rtc if r["event"] == "trace_start")
    host = {int(r["world_us"]) - origin: parse(r["value"]) for r in rtc
            if r["host"] == "true" and r["event"] == "stats"}
    check(len(host) == sum(r["host"] == "true" and r["event"] == "stats" for r in rtc),
          "duplicate host sample time")
    viewer = [parse(r["value"]) for r in rtc if r["host"] == "false" and r["event"] == "stats"
              and "jitter_buffer_emitted=" in r["value"]][-1]
    path = next(iter(host.values()))["path"]
    paths = {parse(r["value"])["path"] for r in rtc if r["event"] == "stats" and "path=" in r["value"]}
    check(paths == {path}, "switched route")
    routes = {int(r["route"]) for r in read(folder/"network.tsv") if int(r["wire_bytes"])}
    check(routes == ({0,1} if path == "direct" else {2,3,4,5}), "network route mismatch")
    emitted = int(viewer.get("jitter_buffer_emitted", 0))
    jitter_us = round(int(viewer["total_jitter_buffer_us"]) / emitted) if emitted else "NA"
    windows = [parse(line) for line in (folder / "phase-00/timing.txt").read_text().splitlines()
               if line.startswith("motion index=")]
    second = 1_000_000
    bins = tuple(t for t in host if t + second in host and
                 any(int(w["start_us"]) <= t and t+second <= int(w["end_us"]) for w in windows))
    check(list(host) == list(range(0,max(host)+1,second)), "missing RTC sample")
    check(all(int(host[t]["tx_bytes"]) <= int(host[t+second]["tx_bytes"]) for t in bins), "tx regressed")
    samples = [(int(host[t+second]["tx_bytes"]) - int(host[t]["tx_bytes"])) * 8
               for t in host if t+second in host
               and any(int(w["start_us"]) <= t and t+second <= int(w["end_us"]) for w in windows)]
    values = {k: timed[k] for k in ("issued", "visible", "visible_p95_us", "visible_p99_us",
              "steady_fps", "gap_p95_us", "gap_p99_us", "stalls_gt100ms", "age_p95_us")}
    values.update(deadline_us=deadline, timely=sum(x <= deadline for x in delays.values()),
                  mean_jitter_buffer_us=jitter_us, transport_bps=round(statistics.mean(samples)) if samples else "NA",
                  matched_seconds=len(samples), passed_phases=sum(r["timing"] == "Some(true)" for r in protocol),
                  verdict=next(read(folder / "result.tsv"))["status"])

    if (folder/"text-reference.csv").exists():
        for offset in [500_000, 1_000_000]:
            rows = [r for f in folder.glob("phase-*/display.csv") for r in read(f, ",")
                    if r["checkpoint"] == "1" and int(r["elapsed_us"]) == offset]
            for field in ["edits", "chars", "critical_errors", "critical_digits"]:
                values[f"{field}_{offset}"] = sum(int(r[field]) for r in rows)
    return values, delays, ledger, bins, path



def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def load(path):
    return json.loads(path.read_text())


def verify(root, commit, row, seal, lock):
    folder = root / "runs" / row["key"]
    meta = load(root/"manifest.json")
    check(meta["revision"] == commit and meta["lock"] == lock, "unexpected build")
    check(sha(root/"manifest.json") == load(root/"seal.json")["sha256"], "unsealed")
    receipt = load(folder/"receipt.json")
    check(receipt["seal"] == sha(root/"manifest.json") and receipt["exit"] == 0, "invalid receipt")
    if commit != FIRST:
        check(meta["parent_roster"] == seal and row["key"] in meta["keys"], "different test cases")
    task = receipt["task"]
    check(task["fps"] == 30 and task["mode"] == row["mode"] and task["route"] == row["route"], "mode or route")
    check(hashlib.sha256(json.dumps(task,sort_keys=True, separators=(",",":"),ensure_ascii=False).encode()).hexdigest() == row["key"], "task mismatch")
    check(sha(folder/"input.world") == task["world"] and sha(folder/"WEBRTC.lock") == lock, "world or lock")
    for name, digest in receipt["files"].items():
        check(sha(folder/name) == digest, "evidence mismatch in " + name)
    return measurements(folder)


FIRST = '8ccd2a3038ee45ce6e55ceb09c90a7dd506deba8'
PREVIEW = 'fb6fb2ed7460e2b37d2f092fc789a84661cd2f36'


def main(first, preview, output):
    sample = list(read(first/"sample.tsv"))
    check(len(sample) == len(set(r["key"] for r in sample)) == 24, "incorrect sample")
    check([r["key"] for r in sample] == load(preview/"manifest.json")["keys"], "roster mismatch")
    lock = load(first/"manifest.json")["lock"]
    seal = sha(first/"manifest.json")
    out, pooled = [], []
    for row in sample:
        a, ta, ledger, bins, path = verify(first, FIRST, row, seal, lock)
        b, tb, schedule, otherbins, route = verify(preview, PREVIEW, row, seal, lock)
        check((ledger, bins, path, a['deadline_us'], a['issued']) == (schedule, otherbins, route, b['deadline_us'], b['issued']), "unmatched inputs")
        common = set(ta) & set(tb)
        for version, values, times in [('first', a, ta), ('preview', b, tb)]:
            tag = {k:row[k] for k in ('key','family','mode','route')}
            out.append(dict(**tag, version=version, **values, common=len(common),
                            common_p95_us=p95([times[k] for k in common])))
        if row["family"] != 'other' and row['mode'] == 'marker':
            pooled.append((ta,tb))
    columns = list(dict.fromkeys(k for r in out for k in r))
    with output.open("w", encoding="utf8", newline="") as f:
        w = csv.DictWriter(f, fieldnames=columns, restval="NA", delimiter="\t",lineterminator="\n")
        w.writeheader()
        w.writerows(out)
    for i in [0,1]:
        delays = [v for pair in pooled for v in pair[i].values()]
        common_delays = [v for pair in pooled for k,v in pair[i].items() if k in pair[1-i]]
        print([FIRST,PREVIEW][i], "WAN marker visible / P95 us, shared / P95 us", len(delays),p95(delays),len(common_delays),p95(common_delays))


if __name__ == "__main__":
    import sys
    main(*(Path(p) for p in sys.argv[1:]))
