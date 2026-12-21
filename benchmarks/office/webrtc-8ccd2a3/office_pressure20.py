"""M159 feedback, actual packets, and separately pixel-confirmed input. No simulation reruns."""
import json
from pathlib import Path
import sys

ROOT = Path(__file__).resolve().parent
sys.path.insert(0, str(ROOT))
import action_chain as a
import office_evidence18 as prior
from four_way import read, parse, check, sha
from office_motion import scrolling

ARMS = [r for r in prior.ARMS if r[0] in ("K12", "G17")]
ARMS.append(("D19", "delay19-24", "b67caf490a6710d2c185c7a40dbcc5387927f147"))
ARMS.append(("T20", "trend20-24", "89e8f74c9e4c113a4d6751c68a78392ba26c2393"))
SDK20 = "032817fda12339558ebd2f3012a1fed12927c182d759c2878d01bcf7a182848f"
SDK19 = "95a54f287ce64b8a3bca3e463a7e28016cf4bf2dd7b89f227f5ecaff1d2a5ef9"


def trace(folder, ids, origin):
    """GCC values are configurations, never evidence of bytes being sent."""
    lines = (folder / "process.log").read_text().splitlines()
    epoch, = [int(parse(s)["epoch_us"]) for s in lines if s.startswith("sim_padding_epoch ")]
    if ids["version"] == "T20":
        lookup = [s for s in lines if s.startswith("sim_trendline_lookup ")]
        check(lookup and all(parse(s) == {"window_size":"10"} for s in lookup), "no trendline lookup")
    events = []
    for s in lines:
        if not s.startswith(("sim_rtt_transition ", "sim_padding_rtt ")):
            continue
        x = {k: int(v) for k, v in parse(s).items()}
        time = x.pop("at_us") - epoch - origin
        if "sample_us" in x:
            change = "pause" if x["paused"] else "resume"
            check(x["floor_us"] > 0 and x["sample_us"] >= x["floor_us"] and
                  (x["sample_us"] - x["floor_us"] > 33333) == bool(x["paused"]), "RTT trigger")
            saved = None
        else:
            change = "config"
            normal = min(x["pushback"], max(x["base"], x["target"]))
            check(x["padding"] == (min(x["base"], x["pushback"]) if x["paused"] else normal),
                  "unexpected recovery config")
            saved = normal - x["padding"]
        events.append(dict(**ids, at_us=time, event=change, paused=x["paused"],
                           sample_us=x.get("sample_us"), floor_us=x.get("floor_us"),
                           base_bps=x.get("base"), target_bps=x.get("target"),
                           pushback_bps=x.get("pushback"), padding_bps=x.get("padding"),
                           reduction_bps=saved))
    return events, epoch


def direct(folder, ids, origin, data, actions, logged_epoch):
    """Offline forward datagram inventory and #75 original media packet timing."""
    packets = [x for x in read(folder / "datagrams.tsv")
               if x["measured"] == "1" and x["route"] == "0"]
    cutoff = 4_200_000
    early = [p for p in packets if int(p["send_us"]) - origin < cutoff]
    check(early and all(p["result"] in {"delivered", "drop"} and
                        int(p["observed_us"]) >= int(p["send_us"]) for p in early),
          "unknown datagram outcome")
    segment = [p for p in early if int(p["send_us"]) - origin >= 3_000_000]
    def outstanding(t):
        pending = [p for p in early if int(p["send_us"]) <= t + origin < int(p["observed_us"])]
        check(all(p["result"] == "delivered" for p in pending), "drop across sample")
        return sum(int(p["bytes"]) for p in pending)

    focus = [h for h in actions if h["action_id"] == 75]
    check(len(focus) == 16 and all(h["issued_us"] == 4133333 and
                                   h["kind"] == "scrolling" for h in focus), "action changed")
    timeline = prior.traffic(folder, ids)
    timeline.update(out_3133333=outstanding(3133333), out_4000000=outstanding(4000000),
                    out_4133333=outstanding(4133333), sent_3to4p2=len(segment),
                    delivered_3to4p2=sum(p["result"] == "delivered" for p in segment))
    rtc = {int(v["frame"]): int(v["rtp"]) for r in read(folder / "rtc.tsv")
           if r["event"] == "decoded" for v in [parse(r["value"])]}
    check(len(rtc) == len(data[5]) == len(set(rtc.values())), "decode timestamp collision")
    playout = {}
    for row in read(folder / "playout.tsv"):
        if row["event"] == "decode":
            v = parse(row["value"])
            stamp = int(v["sim_playout"])
            check(stamp not in playout, "repeated decode")
            playout[stamp] = v, int(row["world_us"]) - origin
    targets = {rtc[h["frame"]] for h in focus if h["visible_us"] is not None}
    tx, received = {}, {}
    for row in read(folder / "wire.tsv"):
        x = parse(row["value"])
        if x.get("pt") != "96" or int(x["rtp"]) not in targets:
            continue
        key = int(x["rtp"]), int(x["ssrc"]), int(x["seq"])
        time = int(row["world_us"]) - origin
        check(int(x["observed_us"]) == time + origin, "wire time")
        if (row["host"], x["sim_wire"]) == ("true", "tx"):
            check(key not in tx, "duplicate original packet")
            tx[key] = time, int(x["marker"])
        if (row["host"], x["sim_wire"]) == ("false", "rx"):
            received.setdefault(key, set()).add(time)
    # The restored media view can repeat a PT96 key after a late RTX copy.
    # First availability is independently checked against playout PacketInfos.
    rx = {k: min(times) for k, times in received.items()}
    rows = []
    for h in focus:
        info = {k: h[k] for k in ("phase", "status", "issued_us", "deadline_us",
                                  "injected_us", "changed_us", "visible_us", "latency_us")}
        info.update(frame=None, scene=None, rtp=None, packets=None, first_tx_us=None,
                    last_tx_us=None, first_rx_us=None, last_rx_us=None, decode_in_us=None, sink_us=None,
                    later_distinct_rx_times=None,
                    tx_to_last_rx_us=None, last_rx_to_visible_us=None)
        if h["visible_us"] is not None:
            frame = h["frame"]
            stamp = rtc[frame]
            v, decode = playout[stamp]
            keys = [k for k in tx if k[0] == stamp]
            check(keys and all(k in rx and tx[k][0] <= rx[k] for k in keys)
                  and len({k[1] for k in keys}) == 1 and sum(tx[k][1] for k in keys) == 1
                  and len(keys) == int(v["packet_infos"]) == int(v["packet_valid"]), "packet coverage")
            t0 = min(tx[k][0] for k in keys)
            t1 = max(tx[k][0] for k in keys)
            r0 = min(rx[k] for k in keys)
            r1 = max(rx[k] for k in keys)
            tail = stamp, int(v["tail_ssrc"]), int(v["tail_seq"])
            epoch = int(v["decode_in_us"]) - origin - decode
            check((logged_epoch is None or logged_epoch == epoch)
                  and int(v["rx_first_us"]) == r0 + origin + epoch
                  and int(v["rx_last_us"]) == r1 + origin + epoch
                  and int(v["decode_status"]) == 0 and tail in keys
                  and int(v["tail_count"]) == 1 and rx.get(tail) == r1
                  and h["changed_us"] <= t0 <= r1 <= decode <= h["decoded_us"] <= h["visible_us"],
                  "playout timing or identity mismatch")
            info.update(frame=frame, scene=h["picked_scene"], rtp=stamp, packets=len(keys),
                        first_tx_us=t0, last_tx_us=t1, first_rx_us=r0, last_rx_us=r1,
                        decode_in_us=decode, sink_us=h["decoded_us"], tx_to_last_rx_us=r1-t0,
                        later_distinct_rx_times=sum(len(received[k])-1 for k in keys),
                        last_rx_to_visible_us=h["visible_us"]-r1)
        rows.append(ids | info)
    return timeline, rows

def response(folder, origin):
    """Reported delay BWE events and observed encoder outputs, not scheduling times."""
    bwe = []
    for row in read(folder / "wire.tsv"):
        if row["host"] == "true" and row["value"].startswith("sim_wire=bwe_delay "):
            x = parse(row["value"])
            check(int(row["world_us"]) == int(x["observed_us"]), "estimator event clock")
            bwe.append((int(row["world_us"])-origin, int(x["detector_state"]), int(x["bitrate_bps"])))
    check(bwe and bwe == sorted(bwe, key=lambda b:b[0]), "missing delay BWE events")
    block = [(t,r) for t,s,r in bwe if 4_000_000 <= t < 5_000_000 and s == 2]
    first, new = block[0] if block else (None, None)
    rates = [r for t,s,r in bwe if t < 4_000_000]
    sent = list(read(folder/"accepted.tsv"))
    frames = [r for r in sent if 4_000_000 <= int(r["observed_us"]) < 5_000_000]
    scales = [r["scale"] for r in sent]
    limited = [int(r["observed_us"]) for r in frames if a.opt(r["rate_bps"]) is not None
               and a.opt(r["rate_bps"]) < 500000]
    return dict(last_delay_before4_bps=rates[-1] if rates else None,
                first_overuse_4to5_us=first, first_overuse_4to5_bps=new,
                first_output_under500k_4to5_us=min(limited, default=None),
                whole_scale_changes=sum(x!=y for x,y in zip(scales,scales[1:])),
                whole_keys=sum(r["class"]=="Key" for r in sent),
                outputs_4to5=len(frames), half_4to5=sum(r["scale"]=="Some(500)" for r in frames),
                key_4to5=sum(r["class"]=="Key" for r in frames),
                output_bytes_4to5=sum(int(r["au_bytes"]) for r in frames))


def main(out, old_repeat, new_repeat, trend_repeat):
    roster, parent = a.q.roster_and_seal()
    a.q.VERSIONS = {v: (name, rev) for v, name, rev in ARMS}
    signatures, summary, timing, windows, pages, events = {}, [], [], [], [], []
    wanted = [r for r in roster if prior.chosen(r, "K12")]
    check(len(wanted) == 3, "focus roster")
    for version, name, rev in ARMS:
        baseline = json.loads((ROOT / name / "manifest.json").read_text())
        again = {"D19":new_repeat, "T20":trend_repeat}.get(version, old_repeat)
        for trial, base in [("primary", ROOT), ("repeat", again)]:
            meta = json.loads((base / name / "manifest.json").read_text())
            jobs = roster if trial == "primary" else wanted
            check(meta["binary"] == baseline["binary"] and meta["revision"] == rev
                  and sorted(meta["keys"]) == sorted(r["key"] for r in jobs), "build or keys")
            if version == "T20":
                check(meta["simulation_sdk_sha256"] == SDK20, "T20 SDK hash")
            if trial == "repeat":
                sdk = {"D19":SDK19, "T20":SDK20}.get(version, prior.sdk_sha(version))
                check(meta["simulation_sdk_sha256"] == sdk and
                      sha(base/name/"manifest.json") != sha(ROOT/name/"manifest.json"), "repeat SDK")
            for r in jobs:
                ids = {k: r[k] for k in ("key", "family", "mode", "route")}
                ids.update(version=version, trial=trial)
                key = r["key"]
                folder = a.q.validated(version, key, parent, base)
                rec = json.loads((folder / "receipt.json").read_text())
                check(set(rec["files"]) == {str(f.relative_to(folder)) for f in folder.rglob("*")
                      if f.is_file() and f.name != "receipt.json"}, "unsealed data")
                origin, = (int(x["world_us"]) for x in read(folder / "rtc.tsv")
                           if x["event"] == "trace_start")
                epoch = None
                if version in ("D19", "T20"):
                    ev, epoch = trace(folder, ids, origin)
                    events.extend(ev)
                m, pixels, schedule, bins, route = a.q.measurements(folder)
                deadline = m["deadline_us"]
                sig = schedule, bins, route, deadline
                check(route == r["route"] and signatures.setdefault(key, sig) == sig, "schedule")
                if r["mode"] == "replay":
                    check(not schedule and not pixels, "unexpected replay actions")
                    continue
                data = a.evidence(folder)
                hits = [ids | x for p in range(16) for x in a.actions(folder, p, data, deadline)]
                seen = {(x["phase"], x["action_id"], x["issued_us"]): x["latency_us"]
                        for x in hits if x["visible_us"] is not None}
                check(seen == pixels and len(hits) == int(m["issued"]), "pixel evidence")
                if r["mode"] == "text":
                    pages.extend(prior.last_page(folder, ids, data, deadline, terminal_slot=True))
                    if r["family"] == "4G" and route == "direct":
                        group, frames = direct(folder, ids, origin, data, hits, epoch)
                        windows.append(group)
                        timing.extend(frames)
                scroll, = scrolling(hits)
                block = [x for x in hits if 4_000_000 <= x["issued_us"] < 5_000_000]
                fields = ("issued", "timely", "visible", "visible_p95_us", "deadline_us",
                          "steady_fps", "gap_p99_us", "transport_bps", "verdict",
                          "critical_errors_1000000", "critical_digits_1000000")
                summary.append(dict(**ids, **response(folder, origin), **{k: m.get(k) for k in fields},
                                    block_issued=len(block),
                                    block_timely=sum(x["status"] == "timely" for x in block),
                                    scroll_issued=scroll["issued"], scroll_timely=scroll["timely"],
                                    receipt=sha(folder/"receipt.json")))
            print("verified", version, trial, flush=True)
    check(len(summary) == 76 and len(windows) == 8 and len(timing) == 128, "missing rows")
    out.mkdir(exist_ok=False)
    for name, rows in [("actions", summary), ("last-page", pages), ("wire", windows),
                       ("action75", timing), ("config", events)]:
        (out/f"{name}.tsv").write_text(a.table(rows))


if __name__ == "__main__":
    main(*map(Path, sys.argv[1:]))
