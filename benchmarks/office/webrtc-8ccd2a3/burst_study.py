"""Compare WebRTC media bursts, not application submits or physical datagrams."""
import sys
from pathlib import Path
from collections import defaultdict, Counter
import math

sys.path.insert(0,str(Path(__file__).resolve().parent))
import protection_study as p
from protection_study import q,t

ARMS=dict(p.ARMS,
          B8=("eight-24","839a160f68a528f18d5e7e1e8aea97e5aea86f1d"),
          B16=("sixteen-24","1d3a8f89d51b6a8e5d2c4c63c565307fa08306a4"))


def quantify(folder):
    tx={}
    reports=defaultdict(list)
    arrivals=defaultdict(Counter)
    osn=set()
    cohorts=defaultdict(Counter)
    video=defaultdict(list)
    for x in q.read(folder/"wire.tsv"):
        e=q.parse(x['value'])
        at=int(x['world_us'])
        q.check(at==int(e["observed_us"]),"clock mismatch")
        kind=e['sim_wire']
        if kind=='nack_tx':
            for s in e['ids'].split(','):
                reports[e['ssrc'],s].append(at)
        elif kind=='tx':
            k=e['ssrc'],e['seq']
            q.check(k not in tx, "wrapped sequence")
            tx[k]=e
            c=cohorts[at]
            size=int(e['payload'])
            c['packets']+=1
            c['bytes']+=size+int(e['pad'])
            media=e['pt']=='96' and size>0
            if media:
                video[e["rtp"]].append(at)
            if e["probe"]=="-1":
                c['regular']+=size+int(e['pad'])
                if media:
                    c['media_packets']+=1
                    c['media_bytes']+=size
            else:
                c['probe']+=size+int(e['pad'])
            if e["pt"]=="35":
                c["fec"]+=size
            elif e["pt"]=="97":
                c["rtx_stream"]+=size
            c['pad']+=int(e['pad'])
        elif kind=='rx' and e['pt']=='96':
            arrivals[e["ssrc"],e["seq"]][at]+=1
        elif kind=='rx' and e['pt']=='97' and e['osn']!='-':
            osn.add((e['rtp'],e['osn'],at))
    ticks=sorted(cohorts)
    def peak(field):
        i=total=best=0
        for now in ticks:
            total+=cohorts[now][field]
            while ticks[i]<=now-5000:
                total-=cohorts[ticks[i]][field]
                i+=1
            best=max(total,best)
        return best
    reordered=[]
    for k,nacks in reports.items():
        if k not in tx:
            continue
        e=tx[k]
        # Both native media receiver and FlexFEC sink log an original. Keep
        # only exact pairs and exclude coincident RTX reconstruction.
        candidates=[at for at,n in arrivals[k].items()
                    if n==2 and (e["rtp"],k[1],at) not in osn]
        if len(candidates)==1 and 0<min(candidates)-min(nacks)<=1000:
            reordered.append(min(candidates)-min(nacks))
    def p99(name):
        values=sorted(c[name] for c in cohorts.values() if c[name])
        return values[math.ceil(.99*len(values))-1] if values else 0
    spans=[max(v)-min(v) for v in video.values()]
    return dict(tx_ticks=len(ticks),media_frames=len(video),
                first_tx_span_us=spans[0],frame_tx_span_p95_us=q.p95(spans),
                all_p99_packets=p99('packets'),regular_media_p99_packets=p99('media_packets'),
                regular_media_p99_bytes=p99('media_bytes'),peak_5ms_bytes=peak('bytes'),
                regular_peak_5ms_bytes=peak('regular'),probe_peak_5ms_bytes=peak('probe'),
                media_peak_5ms_bytes=peak('media_bytes'),padding=sum(c['pad'] for c in cohorts.values()),
                fec_bytes=sum(c['fec'] for c in cohorts.values()),
                rtx_stream_bytes=sum(c['rtx_stream'] for c in cohorts.values()),
                nacked_sequences=len(reports),nack_ids=sum(map(len,reports.values())),
                original_pair_within_1ms=len(reordered),
                original_pair_delay_p95_us=q.p95(reordered))


def run(arms,tag,base=q.ROOT):
    t.ARMS.update(ARMS)
    roster,seal=q.roster_and_seal()
    t.run(base,tag+"-trials.tsv",arms,roster,seal)
    rows=[]
    for sample in roster:
        for version in arms:
            folder=q.validated(version,sample["key"],seal,base)
            identity={k:sample[k] for k in ("key","family","mode","route")}
            q.check(p.t.diagnose(folder,version)['negotiated_flexfec'],"FEC negotiation missing")
            start=p.f.c.startup(folder,version)
            values=quantify(folder)
            rows.append(dict(**identity,version=version,**start,**values))
    t.write_table(tag+"-packets.tsv",rows)


if __name__=="__main__":
    run(["Z1"],"window-repeat",q.ROOT/"window-repeat")
    run(["Z1","B8","B16"],"burst")
