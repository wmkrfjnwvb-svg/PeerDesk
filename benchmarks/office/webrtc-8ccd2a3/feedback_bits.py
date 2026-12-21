"""Audit first loss reports, later arrivals and corrections in original CCFB blocks."""
from pathlib import Path
from collections import defaultdict,Counter
import sys
sys.path.insert(0,str(Path(__file__).resolve().parent))
import shared_path as s
from shared_path import t,q
import probe_gaps

ARMS={"F0":("reporting-24","28315928602165f6175d77842597da52b43ab344"),
      "F1":("coalesce-24","be9355b0b5f662a4ea7d13c8dc8a13ed262d98bc")}


def inspect(folder):
    tx,rx={},{}
    blocks=Counter()
    flags={"tx":defaultdict(list),"rx":defaultdict(list)}
    losses=[]
    delays=[]
    for row in q.read(folder/"wire.tsv"):
        e=q.parse(row["value"])
        at=int(row["world_us"])
        host=row["host"]=="true"
        kind=e['sim_wire']
        if kind in ('tx','rx'):
            key=(e['ssrc'],int(e['seq']))
            if kind=='tx':
                q.check(key not in tx,"ambiguous sequence number")
                tx[key]=e
            else:
                rx.setdefault(key,at)
        elif kind.startswith("ccfb_"):
            q.check(e['ccfb_status']=='ok' and at==int(e['observed_us']),"unparsed CCFB")
            block=e["rtcp_bytes"],e["reports"]
            if host:
                blocks[block]-=1
                q.check(blocks[block]>=0,"unmatched CCFB arrival")
            else:
                blocks[block]+=1
            if e["reports"]=="-":
                continue
            for group in e["reports"].split(","):
                ssrc,first,bits=group.split(":")
                if bits=="-":
                    continue
                q.check(set(bits)<={'0','1'},"invalid CCFB flags")
                for i,flag in enumerate(bits):
                    key=(ssrc,(int(first)+i)%65536)
                    flags[kind[-2:]][key].append((at,flag))
        elif host and kind=="bwe_loss":
            losses.append((at,int(e["target_bps"])))
        elif host and kind=="bwe_delay":
            delays.append(int(e["detector_state"]))
    result=dict(unmatched_tx_blocks=sum(blocks.values()))
    for side,records in flags.items():
        misses={k:v[0][0] for k,v in records.items() if v[0][1]=='0'}
        known={k:a for k,a in misses.items() if k in tx}
        gaps=[rx[k]-a for k,a in known.items() if k in rx]
        corrections=[next(b for b,v in records[k] if v=='1')-a for k,a in known.items()
                     if any(v=='1' for _,v in records[k])]
        data=dict(sequences=len(records),initial_missing=len(misses),unsent=len(misses)-len(known),
                  eventually_received=len(gaps),never_observed=len(known)-len(gaps),
                  late_0_1000us=sum(0<=d<=1000 for d in gaps),already_arrived=sum(d<0 for d in gaps),
                  corrections=len(corrections),correction_p95_us=q.p95(corrections),
                  initial_probe_missing=sum(tx[k]["probe"]!="-1" for k in known))
        result.update({side+"_"+k:v for k,v in data.items()})
    q.check(losses,"missing sender bitrate observations")
    origin=next(int(x["world_us"]) for x in q.read(folder/"rtc.tsv")
                if x["event"]=="trace_start")
    windows=set()
    for phase in range(16):
        rows=[q.parse(line) for line in (folder/f"phase-{phase:02d}"/"timing.txt").read_text().splitlines()
              if line.startswith("motion ") and q.parse(line).get("index")=="0"]
        q.check(len(rows)==1,"expected a unique first motion period")
        windows.add((int(rows[0]["start_us"]),int(rows[0]["end_us"])))
    q.check(len(windows)==1,"motion window varies across phases")
    start,end=windows.pop()
    q.check(0<=start<end,"invalid motion period")
    result.update(rate_changes=len(losses),delay_reports=len(delays),
                  rate_halvings=sum(b*2<=a and a>0 for (_,a),(_,b) in zip(losses,losses[1:])),
                  peak_bwe_bps=max(x[1] for x in losses),
                  first_motion_start_us=start, first_motion_end_us=end,
                  first_motion_min_bwe_update_bps=min((r for at,r in losses if start<=at-origin<end),
                                                       default='NA'))
    return result


def run(arms,prefix,base=q.ROOT):
    s.run(arms,prefix,base)
    roster,seal=q.roster_and_seal()
    result,probes=[],[]
    for sample in roster:
        for version in arms:
            folder=q.validated(version,sample["key"],seal,base)
            row={k:sample[k] for k in ("key","family","mode","route")}
            row["version"]=version
            result.append(dict(**row,**inspect(folder)))
            if row["mode"]=="marker" and row["family"]=="other":
                probes.append(dict(**row,**probe_gaps.describe(folder)))
    t.write_table(prefix+"-bits.tsv",result)
    t.write_table(prefix+"-probes.tsv",probes)

if __name__=="__main__":
    run(ARMS,"feedback-bits")
    if "--first" not in sys.argv:
        run(ARMS,"feedback-bits-repeat",q.ROOT/"bits-repeat")
