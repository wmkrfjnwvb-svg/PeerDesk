"""Associate candidate RTX tails and late frames. No packet is scored as visible."""
from collections import defaultdict
from pathlib import Path
import sys
sys.path.insert(0,str(Path(__file__).resolve().parent))
from feedback_bits import q,t,ARMS as observer
import feedback_bits as feedback

ARMS={"N":("nopad-24","92c340b8a10dff578bcd753f67c8640305643c05"),
      "R":("quick-24","2e0ad4ee7c57355ce68107cd39cf0e848d92ff53")}


def rolling(samples,width):
    total=left=peak=0
    for at,size in samples:
        total+=size
        while samples[left][0]<=at-width:
            total-=samples[left][1]
            left+=1
        peak=max(peak,total)
    return peak


def diagnostic(folder):
    events=list(q.read(folder/"rtc.tsv"))
    epoch=next(int(x["world_us"]) for x in events if x["event"]=="trace_start")
    q.check(epoch==10000, "unexpected bootstrap for scroll comparison")
    sent={}
    nacks=defaultdict(list)
    rtx={}
    times=defaultdict(list)
    received=defaultdict(list)
    all_rtp=[]
    probe=non_probe=non_requested=unknown=0
    for r in q.read(folder/"wire.tsv"):
        e=q.parse(r["value"])
        at=int(r["world_us"])
        kind=e["sim_wire"]
        if kind=="nack_rx":
            for seq in e["ids"].split(","):
                nacks[e["ssrc"],seq].append(at)
        if kind not in ("tx","rx"):
            continue
        ssrc,seq,stamp,pt=e["ssrc"],e["seq"],e["rtp"],e["pt"]
        payload=int(e["payload"])
        if kind=="tx":
            all_rtp.append((at,payload+int(e["pad"])))
            if pt=="96" and payload:
                q.check((stamp,seq) not in sent, "repeated original")
                sent[stamp,seq]=(ssrc,at)
                times[stamp].append(at)
            elif pt=="97" and payload:
                q.check((ssrc,seq) not in rtx,"repeated RTX")
                rtx[ssrc,seq]=(stamp,at,payload,e["probe"]!="-1")
        elif pt=="97" and e["osn"]!="-":
            rec=(at,stamp,e["osn"])
            if rec not in received[ssrc,seq]:
                received[ssrc,seq].append(rec)
    tails=defaultdict(list)
    intervals=[]
    for packet,(stamp,at,size,is_probe) in rtx.items():
        if is_probe:
            probe+=size
            continue
        non_probe+=size
        if len(received[packet])!=1:
            unknown+=size
            continue
        arrival,stamp2,seq=received[packet][0]
        q.check(stamp==stamp2 and at<=arrival,"inconsistent RTX")
        if (stamp,seq) not in sent:
            unknown+=size
            continue
        ssrc,original=sent[stamp,seq]
        eligible=[n for n in nacks[ssrc,seq] if original<=n<=at]
        if eligible:
            dt=at-max(eligible)
            intervals.append(dt)
            tails[stamp,ssrc,seq,arrival].append(dt)
        else:
            non_requested+=size
    waits=[]
    for row in q.read(folder/"playout.tsv"):
        if row["event"]!="decode":
            continue
        e=q.parse(row["value"])
        if e.get("tail_count")!="1" or e["decode_status"]!="0":
            continue
        arrival=int(row["world_us"])+int(e["rx_last_us"])-int(e["decode_in_us"])
        k=(e['sim_playout'],e['tail_ssrc'],e['tail_seq'],arrival)
        if len(tails[k])==1:
            waits.append(tails[k][0])
    actions=[q.parse(x) for x in (folder/"phase-00/timing.txt").read_text().splitlines()
             if x.startswith("action ")]
    injected=[int(x["injected_us"])-int(x["issued_us"]) for x in actions if x["injected_us"].isdigit()]
    dec=[int(x["world_us"]) for x in events if x["event"]=="decoded"]
    spans=[max(v)-min(v) for v in times.values()]
    all_rtp.sort()
    return dict(nonprobe_payload=non_probe,probe_payload=probe,nonprobe_no_prior_nack=non_requested,
                nonprobe_unmatched=unknown,matched=len(intervals),matched_p95_us=q.p95(intervals),
                matched_gt20ms=sum(d>20000 for d in intervals),tail_matches=len(waits),
                tail_p95_us=q.p95(waits),tail_gt20ms=sum(d>20000 for d in waits),
                issued_actions=len(actions),injected=len(injected),injected_p95_us=q.p95(injected),
                rtp_peak_1ms=rolling(all_rtp,1000),rtp_peak_10ms=rolling(all_rtp,10000),
                media_span_p95_us=q.p95(spans),decoded=len(dec),
                decode_gap_lt_refresh=sum(0<=b-a<16667 for a,b in zip(dec,dec[1:])))


def diagnostics(arms,prefix,base):
    roster,seal=q.roster_and_seal()
    q.VERSIONS=arms
    rows=[]
    for sample in roster:
        for version in arms:
            folder=q.validated(version,sample["key"],seal,base)
            row={k:sample[k] for k in ("key","family","mode","route")}
            rows.append(dict(**row,version=version,**diagnostic(folder)))
    t.write_table(prefix+"-repair.tsv",rows)


if __name__=="__main__":
    for suffix,base in [("",q.ROOT),("-repeat",q.ROOT/"sender-repeat")]:
        arms={"F1":observer["F1"],**ARMS}
        feedback.run(arms,"sender"+suffix,base)
        diagnostics(arms,"sender"+suffix,base)
