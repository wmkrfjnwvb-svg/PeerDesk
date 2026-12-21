"""Read actual RTCP format and first-update delivery in a paired comparison."""
from pathlib import Path
from collections import defaultdict
import sys
sys.path.insert(0,str(Path(__file__).resolve().parent))
from wire_trials import ARMS,t,q

W=("ccfb-24","9b563df74b1f203849b7ded190ccf0703fa375a6")


def startup(folder, version):
    rtc=list(q.read(folder/"rtc.tsv"))
    origin=next(int(x["world_us"]) for x in rtc if x["event"]=="trace_start")
    outputs=[(int(x["world_us"])-origin,q.parse(x["value"])) for x in rtc if x["event"]=="decoded"]
    flags={x["event"]:x["value"] for x in q.read(folder/"playout.tsv") if x["event"]!="decode"}
    result={k:flags.get(k,"NA") for k in ("ccfb_Offer","ccfb_Answer","twcc_Answer")}
    opened=[]
    feedback=defaultdict(list)
    first=None
    packets=[]
    for x in q.read(folder/"wire.tsv"):
        e=q.parse(x["value"])
        at=int(x["world_us"])
        q.check(int(e["observed_us"])==at,"clock mismatch")
        at-=origin
        kind=e["sim_wire"]
        if kind=="open":
            opened.append(x["host"])
        elif kind in ("ccfb_tx","ccfb_rx","twcc_tx","twcc_rx"):
            q.check((x["host"]=="true") == kind.endswith("_rx"),"feedback direction")
            feedback[kind].append((at,int(e["rtcp_bytes"])))
        elif kind=="tx" and e["pt"]=="96" and int(e["payload"]):
            if first is None:
                first=e["rtp"]
            if e["rtp"]==first:
                packets.append(at)
        else:
            q.check(kind in ("nack_tx","nack_rx","tx","rx"),"unexpected event")
    q.check(sorted(opened)==["false","true"] and packets,"missing events")
    if version!="R":
        q.check(flags["ccfb_Answer"]=="true" and flags["ccfb_Offer"]=="true" and
                flags["twcc_Answer"]=="false","unexpected selection")
        q.check(feedback["ccfb_tx"] and feedback["ccfb_rx"] and not feedback["twcc_tx"] and
                not feedback["twcc_rx"],"expected RTCP FMT 11")
    for k in ("ccfb_tx","ccfb_rx","twcc_tx","twcc_rx"):
        items=feedback[k]
        result[k+"_blocks"]=len(items) if version!="R" else "NA"
        result[k+"_first_us"]=items[0][0] if items else "NA"
        result[k+"_bytes"]=sum(n for _,n in items) if version!="R" else "NA"
    result.update(first_packets=len(packets),first_tx_end_us=max(packets),
                  first_gap_us=max((b-a for a,b in zip(packets,packets[1:])),default=0))
    for fid in (1,2,3):
        result[f"frame{fid}_us"]=next((at for at,x in outputs if x["frame"]==str(fid)),"NA")
    limit=int(next(q.read(folder/"metrics.tsv"))["r_us_initial"])+80000
    seen=[]
    issued=0
    for n in range(16):
        action=next((q.parse(line) for line in (folder/f"phase-{n:02d}/timing.txt").read_text().splitlines()
                     if line.startswith("action ")),None)
        if action:
            issued+=1
            if action["visible_us"]!="NA":
                seen.append(int(action["visible_us"])-int(action["issued_us"]))
    result.update(first_issued=issued,first_timely=sum(a<=limit for a in seen),
                  first_visible=len(seen),first_input_p95_us=q.p95(seen),deadline_us=limit)
    return result


def run(root, target, variant=W):
    roster,seal=q.roster_and_seal()
    t.ARMS.update(R=ARMS["R"],W=variant)
    t.run(root,target+"-trials.tsv","RW",roster,seal)
    rows=[]
    for sample in roster:
        for version in ("R","W"):
            folder=q.validated(version,sample["key"],seal,root)
            fields={k:sample[k] for k in ("key","family","mode","route")}
            rows.append(dict(**fields,version=version,**startup(folder,version)))
    t.write_table(target+"-startup.tsv",rows)


if __name__=="__main__":
    run(q.ROOT,"ccfb")
