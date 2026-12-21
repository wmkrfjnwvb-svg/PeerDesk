"""Verify hop accounting and compare two actual feedback formats offline."""
from pathlib import Path
from collections import defaultdict, Counter
import json
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import burst_study as burst
import rtx_cost
from burst_study import t, q

ARMS = {
    "C": ("path-24", "5aee52a60807d29848f4bbdb5e05448b89e163d3"),
    "D15": ("twcc-24", "af9843c68d5f487f14109a564a91ae3b09b67341"),
}


def observations(folder, route):
    receipt = json.loads((folder / "receipt.json").read_text())
    q.check("datagrams.tsv" in receipt["files"], "unsealed datagrams")
    origin = next(int(e["world_us"]) for e in q.read(folder/"rtc.tsv")
                  if e["event"] == "trace_start")
    checks = defaultdict(Counter)
    packets = defaultdict(list)
    previous = -1
    measured = 0
    for seq, r in enumerate(q.read(folder/"datagrams.tsv")):
        hop = int(r["route"])
        q.check(hop in (range(2) if route=="direct" else range(2,6)), "wrong route")
        q.check(seq == int(r["seq"]), "non-contiguous packet order")
        stamp = int(r["send_us"])
        phase = int(r["measured"])
        q.check(measured <= phase <= 1 and previous <= stamp, "clock reversal")
        q.check(stamp >= origin if phase else stamp <= origin, "epoch mismatch")
        previous, measured = stamp, phase
        counts = checks[phase,hop]
        counts["datagrams"] += 1
        q.check(counts["datagrams"] == int(r["ordinal"]), "non-contiguous hop")
        kind = r["kind"]
        q.check(kind in ("media", "control") and bool(r["media_id"]) == (kind=="media"),
                "unknown kind")
        name = "media" if kind == "media" else "quic"
        size = int(r["bytes"])
        counts["wire_bytes"] += size
        counts[name+"_wire_bytes"] += size
        status = r["result"]
        q.check(status in ("pending", "delivered", "drop"), "unknown network terminal state")
        seen = int(r["observed_us"]) if r["observed_us"] else None
        retired = int(r["retired_us"]) if r["retired_us"] else None
        if status == "pending":
            q.check(seen is None and retired is None, "pending has delivery")
            counts[name+"_pending"] += 1
        else:
            q.check(stamp <= seen and (retired is None or seen <= retired), "negative latency")
            if status == "delivered":
                counts["delivered"] += 1
                counts[name+"_delivered"] += 1
            else:
                counts[name+"_drops"] += 1
        if phase:
            packets[hop,kind].append((stamp-origin, size, seen, retired, status))
    totals = list(q.read(folder/"network.tsv"))
    q.check([int(a["route"]) for a in totals] == list(range(6)), "hop list")
    for r in totals:
        for k in r:
            if k != "route":
                q.check(int(r[k]) == checks[1,int(r["route"])][k], "totals mismatch "+k)
    for (hop, kind), rows in sorted(packets.items()):
        arrived = [(a+origin,c,d) for a,b,c,d,s in rows if s=="delivered"]
        # Strictly inverted physical arrival order. Equal-time delivery
        # cannot be ordered from an end-of-run snapshot.
        newest = -1
        out_of_order = 0
        for sent,seen,retired in arrived:
            out_of_order += int(seen < newest)
            newest = max(seen,newest)
        yield dict(hop=hop,kind=kind,packets=len(rows),bytes=sum(e[1] for e in rows),
                   bytes_100ms=sum(e[1] for e in rows if e[0] < 100000),
                   drops=sum(e[-1]=="drop" for e in rows),
                   pending=sum(e[-1]=="pending" for e in rows),
                   delivered=len(arrived),arrived_before_earlier_send=out_of_order,
                   delivery_p95_us=q.p95([b-a for a,b,c in arrived]),
                   retirement_p95_us=q.p95([c-b for a,b,c in arrived if c is not None]))


def feedback(folder, twcc):
    flags = {x["event"]:x["value"] for x in q.read(folder/"playout.tsv")
             if x["event"]!="decode"}
    q.check(flags["ccfb_Offer"] == flags["ccfb_Answer"] == str(not twcc).lower()
            and flags["twcc_Offer"] == "true" and flags["twcc_Answer"] == str(twcc).lower(),
            "unexpected SDP selection")
    expected = "twcc" if twcc else "ccfb"
    origin = next(int(x["world_us"]) for x in q.read(folder/"rtc.tsv")
                  if x["event"]=="trace_start")
    events = defaultdict(list)
    for x in q.read(folder/"wire.tsv"):
        event = q.parse(x["value"])
        kind = event["sim_wire"]
        if not kind.startswith(("ccfb_","twcc_")):
            continue
        q.check(kind in (expected+"_rx",expected+"_tx") and
                (x["host"]=="true") == kind.endswith("rx"),"unexpected RTCP direction/format")
        events[kind[-2:]].append((int(x["world_us"])-origin,int(event["rtcp_bytes"])))
    result = {"feedback":expected}
    for direct in ["tx","rx"]:
        rows = events[direct]
        q.check(rows,"no RTCP "+direct)
        result[direct+"_blocks"] = len(rows)
        result[direct+"_first_us"] = rows[0][0]
        result[direct+"_bytes"] = sum(b for _,b in rows)
    return result


def run(arms, name, base=q.ROOT):
    roster, seal = q.roster_and_seal()
    t.ARMS.update(arms)
    t.run(base, name+"-trials.tsv", list(arms), roster, seal)
    hops, events = [], []
    for sample in roster:
        for version in arms:
            folder = q.validated(version, sample["key"], seal, base)
            identity = {k:sample[k] for k in ("key","family","mode","route")}
            identity["version"] = version
            hops.extend(dict(**identity, **h) for h in observations(folder, sample["route"]))
            events.append(dict(**identity, **feedback(folder,version=="D15"),
                               **burst.quantify(folder), **rtx_cost.cost(folder)))
    t.write_table(name+"-hops.tsv",hops)
    t.write_table(name+"-events.tsv",events)


if __name__ == "__main__":
    run(ARMS, "shared")
    run(ARMS, "shared-repeat", q.ROOT/"shared-repeat")
