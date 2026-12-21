"""Compare the exact same input actions at the same scanout phases, four paths through the 30 fps experiment."""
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
    video = list(read(folder / "accepted.tsv"))
    units = [int(r["au_bytes"]) for r in video if any(t <= int(r["observed_us"]) < t+second for t in bins)]
    values.update(video_bps=round(sum(units)*8/len(bins)) if bins else "NA",
                  peak_bps=max(samples, default="NA"),
                  half_frames=sum(r["scale"] == "Some(500)" for r in video),
                  idrs=sum(r["class"] == "Key" for r in video))
    if (folder/"text-reference.csv").exists():
        for offset in [500_000, 1_000_000]:
            rows = [r for f in folder.glob("phase-*/display.csv") for r in read(f, ",")
                    if r["checkpoint"] == "1" and int(r["elapsed_us"]) == offset]
            for field in ["edits", "chars", "critical_errors", "critical_digits"]:
                values[f"{field}_{offset}"] = sum(int(r[field]) for r in rows)
    return values, delays, ledger, bins, path


# Only the locked 30 fps batch. No substitute labels or reclassification.
VERSIONS = {
    "B": ("refine-24", "1d7ef124780fbbd2c9fb7a61bcde5e092b1d611a"),
    "C": ("motion-24", "914f522b25bf708b3f8a13e245a48341f646a065"),
    "D": ("playout-24", "9e4727d21d98086256470685d32bae176e1afc2b"),
    "E": ("combined-24", "eb78345f3775b04377d3c9d5f3ff6d581dd3ce56"),
}


def sha(file):
    return hashlib.sha256(file.read_bytes()).hexdigest()


def validated(version, key, parent, base):
    name, revision = VERSIONS[version]
    dataset = base / name
    folder = dataset / "runs" / key
    manifest = json.loads((dataset / "manifest.json").read_text())
    seal = json.loads((dataset / "seal.json").read_text())["sha256"]
    check(seal == sha(dataset / "manifest.json") and manifest["revision"] == revision,
          "different build identity")
    check(key in manifest["keys"] and manifest["parent_roster"] == parent, "different roster")
    rec = json.loads((folder / "receipt.json").read_text())
    check(rec["exit"] == 0 and rec["seal"] == seal, "incomplete receipt")
    task = rec["task"]
    encoded = json.dumps(task, sort_keys=True, ensure_ascii=False, separators=(",", ":")).encode()
    check(hashlib.sha256(encoded).hexdigest() == key and task["fps"] == 30, "different task or fps")
    check(task["world"] == sha(folder / "input.world") and manifest["lock"] == sha(folder / "WEBRTC.lock"),
          "input or upstream changed")
    for file, digest in rec["files"].items():
        check(sha(folder / file) == digest, f"changed evidence {key} {file}")
    return folder


def compare(row, parent, base=ROOT):
    data = {}
    signature = None
    for version in VERSIONS:
        folder = validated(version, row["key"], parent, base)
        values, times, ledger, bins, path = measurements(folder)
        match = ledger, bins, path, values["deadline_us"], values["issued"]
        if signature is None:
            signature = match
        check(match == signature and path == row["route"], "different input sequence, window, path or deadline")
        if version in ("D", "E", "F", "G"):
            values.update(evidence(folder))
        data[version] = values, times

    common = set.intersection(*(set(t) for _, t in data.values()))
    output = []
    for version, (values, times) in data.items():
        identity = {k: row[k] for k in ("key", "family", "mode", "route")}
        entry = dict(**identity, version=version, **values)
        entry.update(common_actions=len(common), common_p95_us=p95([times[k] for k in common]))
        for other, (_, other_times) in data.items():
            shared = times.keys() & other_times.keys()
            entry[f"shared_{other}"] = len(shared)
            entry[f"shared_{other}_p95_us"] = p95([times[k] for k in shared])
        output.append(entry)
    return output


def table(roster, parent, base, target):
    results = [record for row in roster for record in compare(row, parent, base)]
    fields = list(dict.fromkeys(k for row in results for k in row))
    with (ROOT / target).open("w", newline="", encoding="utf-8") as stream:
        writer = csv.DictWriter(stream, fieldnames=fields, delimiter="\t", lineterminator="\n", restval="NA")
        writer.writeheader()
        writer.writerows(results)
    print("audited", len(results), "runs across", len(roster), "paired tasks")


def roster_and_seal():
    root = ROOT / "first24"
    roster = list(read(root / "sample.tsv"))
    parent = json.loads((root / "seal.json").read_text())["sha256"]
    check(sha(root / "manifest.json") == parent, "original manifest changed")
    manifest = json.loads((root / "manifest.json").read_text())
    check(manifest["revision"] == "8ccd2a3038ee45ce6e55ceb09c90a7dd506deba8", "wrong original build")
    check(sha(root / "cases.json") == manifest["inputs"]["cases.json"], "world roster changed")
    cases = json.loads((root / "cases.json").read_text())
    check(len(roster) == len({r["key"] for r in roster}) == 24, "missing planned pairs")
    worlds = set()
    for row in roster:
        rec = json.loads((root / "runs" / row["key"] / "receipt.json").read_text())
        task = rec["task"]
        check(rec["seal"] == parent and task["mode"] == row["mode"] and task["route"] == row["route"],
              "original receipt mismatch")
        encoded = json.dumps(task, sort_keys=True, ensure_ascii=False, separators=(",", ":")).encode()
        check(hashlib.sha256(encoded).hexdigest() == row["key"], "wrong original task")
        check(any(not w["shared"] and w["sha256"] == task["world"] and w["seed"] == task["seed"]
                  and w["fps"] == task["source_fps"] and w["world_hash"] == row["world"]
                  and all(w[k] == row[k] for k in ("family", "name", "group")) for w in cases),
              "unmatched world label")
        worlds.add((row["family"], task["world"], task["mode"], task["route"]))
    check(len(worlds) == 24 and len({w[1] for w in worlds}) == 4, "incomplete mode/route pairs")
    return roster, parent


def main():
    roster, parent = roster_and_seal()
    table(roster, parent, ROOT, "four-way.tsv")
    repeat = ROOT / "interaction-repeat"
    if repeat.is_dir():
        table([r for r in roster if r["mode"] == "marker"], parent, repeat, "repeated.tsv")


if __name__ == "__main__":
    main()
