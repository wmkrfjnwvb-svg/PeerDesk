"""Count observed FlexFEC/RTX traffic and uniquely timed tails without inferring repair success."""
from collections import Counter, defaultdict
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
from packet_timing import analyze, q, t, FRAME_US
from wire_trials import ARMS


def inspect(folder, sample):
    _, frames = analyze(sample, folder)
    epoch = next(int(x["world_us"]) for x in q.read(folder/"rtc.tsv") if x["event"]=="trace_start")
    decodes={}
    flags=set()
    for x in q.read(folder/"playout.tsv"):
        if x["event"]=="decode":
            m=q.parse(x["value"])
            decodes[m["sim_playout"]]=m
        elif x["value"]=="true":
            flags.add(x["event"])
    q.check({"flexfec_Offer","flexfec_Answer","fec_fr_Offer"}<=flags,"missing negotiation")
    tx={}
    stream=defaultdict(set)
    rx=Counter()
    rtx=Counter()
    opened=[]
    seconds=defaultdict(Counter)
    for x in q.read(folder/"wire.tsv"):
        e=q.parse(x["value"])
        at=int(x["world_us"])
        q.check(int(e["observed_us"])==at,"clock mismatch")
        kind=e["sim_wire"]
        if kind=="open":
            opened.append(x["host"])
            continue
        q.check((x["host"]=="true")== (kind in ("tx","nack_rx")),"direction mismatch")
        if kind in ("nack_rx","nack_tx"):
            continue
        q.check(kind in ("tx","rx"),"malformed event")
        pt=e["pt"]
        key=(e["ssrc"],e["seq"],e["rtp"])
        at-=epoch
        stream[pt].add(e["ssrc"])
        if kind=="tx":
            q.check(key not in tx, "ambiguous sender key")
            tx[key]=at
            traffic=seconds[at//1_000_000]
            name={"96":"media","97":"rtx_stream","35":"fec"}[pt]
            traffic[name]+=int(e["payload"])
            traffic["padding"]+=int(e["pad"])
            if e["probe"]!="-1":
                traffic["probed_payload"]+=int(e["payload"])
        elif pt=="96":
            # M159 calls the media stream and FlexFEC packet sink. Keep multiplicity.
            rx[(key,at)]+=1
        elif pt=="97" and e["osn"]!="-":
            rtx[e["osn"],e["rtp"],at]+=1
    q.check(sorted(opened)==["false","true"],"bad logger lifecycle")
    q.check(set(stream)<={"96","97","35"} and all(len(s)==1 for s in stream.values()), "unknown stream")
    q.check(len(set.union(*stream.values()))==len(stream),"SSRC collision")
    media=next(iter(stream["96"]))
    for f in frames:
        m=decodes[f["rtp"]]
        n=int(m["tail_count"])
        q.check(0<n<=int(m["packet_infos"]),"bad terminal multiplicity")
        if n!=1:
            q.check("tail_seq" not in m and "tail_ssrc" not in m,"ambiguous tail metadata")
            f["tail"]="tied"
            continue
        seq=m["tail_seq"]
        key=m["tail_ssrc"],seq,f["rtp"]
        at=f["last_rx_us"]
        q.check(key in tx and key[0]==media and tx[key]<=at,"unknown unique media tail")
        observed=rx[key,at]
        copy=rtx[seq,f["rtp"],at]
        if observed==2 and not copy:
            f["tail"]="double_media"
        elif observed==1 and copy==1:
            f["tail"]="aligned_rtx"
        elif observed==1 and not copy:
            f["tail"]="single_unknown"
        else:
            f["tail"]="ambiguous"
    by_id={r["frame"]:r for r in frames}
    motion=[r for r in frames if r["window"] in ("scroll","video")]
    slow=[r for r in motion if r["hold_us"]>FRAME_US]
    out=dict(output=len(frames),motion=len(motion),long_hold=len(slow),
             prior_overlap=sum(f["prior_overlap_us"]>0 for f in slow),
             prior_hold_gt_frame=sum(f["prior_overlap_us"]>FRAME_US for f in slow))
    for category in ("double_media","aligned_rtx","single_unknown","tied","ambiguous"):
        out["tail_"+category]=sum(r["tail"]==category for r in frames)
        out["prior_"+category]=sum(by_id.get(f["later_frame_id"],{}).get("tail")==category for f in slow)
    return out, [dict(second=s,**{k:values[k] for k in ("media","rtx_stream","fec","padding","probed_payload")})
                 for s,values in sorted(seconds.items())]


def run(version, name, revision):
    roster,seal=q.roster_and_seal()
    q.VERSIONS={version:(name,revision)}
    summary=[]
    detail=[]
    for sample in roster:
        folder=q.validated(version,sample["key"],seal,q.ROOT)
        identity={k:sample[k] for k in ("key","family","mode","route")}
        data,traffic=inspect(folder,sample)
        summary.append(dict(**identity,**data))
        detail.extend(dict(**identity,**line) for line in traffic)
    t.write_table(name+"-tails.tsv",summary)
    t.write_table(name+"-traffic.tsv",detail)
    print(len(summary),"tasks",len(detail),"observed transmission bins")


if __name__=="__main__":
    run("S", *ARMS["S"])
