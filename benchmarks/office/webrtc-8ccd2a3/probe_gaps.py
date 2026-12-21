"""Observed gaps at a fixed input, independent of packet or frame numbering."""
from collections import Counter, defaultdict
from pathlib import Path
import sys
sys.path.insert(0,str(Path(__file__).resolve().parent))
from shared_path import q,t
from order_study import ARMS


def describe(folder):
    rtc=list(q.read(folder/"rtc.tsv"))
    base=next(int(x["world_us"]) for x in rtc if x["event"]=="trace_start")
    decoded={int(r["frame"]): (r["rtp"], int(x["world_us"])-base)
             for x in rtc if x["event"]=="decoded" for r in [q.parse(x["value"])]}
    frames=list(q.read(folder/"accepted.tsv"))
    tx=defaultdict(list)
    probes=defaultdict(list)
    for row in q.read(folder/"wire.tsv"):
        e=q.parse(row["value"])
        if e["sim_wire"]!="tx":
            continue
        at=int(row["world_us"])-base
        if e["probe"]!="-1":
            probes[e["probe"]].append((at,int(e["payload"])+int(e["pad"]),e["pt"]))
        if e["pt"]=="96" and int(e["payload"]):
            tx[e["rtp"]].append(at)
    out={}
    for source in [47,48,152]:
        frame=next((r for r in frames if int(r["source"])==source),None)
        if frame is None or int(frame["frame"]) not in decoded:
            for k in ("frame","size","rate","observer","tx","decoded"):
                out[k+str(source)]="NA"
            continue
        fid=int(frame["frame"])
        stamp,when=decoded[fid]
        for k,value in zip(("frame","size","rate","observer","tx","decoded"),
                           (fid,frame["au_bytes"],frame["rate_bps"],frame["observed_us"],min(tx[stamp]),when)):
            out[k+str(source)]=value
    middle=[v for v in probes.values() if 5000000<=v[0][0]<7000000]
    out.update(probes_total=len(probes),scroll_probes=len(middle),
               scroll_probe_earliest_us=min((v[0][0] for v in middle),default="NA"),
               scroll_probe_last_us=max((v[-1][0] for v in middle),default="NA"),
               scroll_probe_packets=sum(len(v) for v in middle),
               scroll_probe_bytes=sum(b for v in middle for _,b,_ in v),
               scroll_probe_pt97_bytes=sum(b for v in middle for _,b,pt in v if pt=="97"))
    gaps=[]
    for i in range(16):
        times=[int(r["at_us"]) for r in q.read(folder/f"phase-{i:02d}/slots.csv",",")
               if r["fresh"]=="1" and 5000000<=int(r["at_us"])<7000000]
        gaps.append(max((b-a for a,b in zip(times,times[1:])),default=0))
    out.update(scroll_fresh_max_gap_min_us=min(gaps),scroll_fresh_max_gap_max_us=max(gaps))
    return out


def run(arms, output):
    roster,seal=q.roster_and_seal()
    q.VERSIONS=arms
    data=[]
    for r in roster:
        if r["family"]!="other" or r["mode"]!="marker":
            continue
        for version in arms:
            folder=q.validated(version,r["key"],seal,q.ROOT)
            data.append(dict(key=r["key"],route=r["route"],version=version,**describe(folder)))
    t.write_table(output,data)


if __name__=="__main__":
    run(ARMS,"order-probes.tsv")
