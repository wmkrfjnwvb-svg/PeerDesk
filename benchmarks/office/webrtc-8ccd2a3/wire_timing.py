"""Pair completed WebRTC receive observations with in-session sender events."""
import sys
from pathlib import Path
from collections import Counter, defaultdict

sys.path.insert(0, str(Path(__file__).resolve().parent))
import packet_timing as p
from packet_timing import q, t

REV = "db9336a8c6d973efd9c8c4cd6ed67392dcb1d153"
NA = "NA"


def chronology(folder, frames):
    epoch = next(int(r["world_us"]) for r in q.read(folder/"rtc.tsv") if r["event"]=="trace_start")
    tx, rx = {}, {}
    nack = {"nack_tx":defaultdict(list), "nack_rx":defaultdict(list)}
    opened = []
    for row in q.read(folder/"wire.tsv"):
        event = q.parse(row["value"])
        at = int(row["world_us"])
        q.check(at == int(event["observed_us"]), "event clock mismatch")
        at -= epoch
        kind = event["sim_wire"]
        if kind == "open":
            opened.append(row["host"])
            continue
        q.check(row["host"] == ("true" if kind in ("tx","nack_rx") else "false"), "wrong direction")
        if kind in nack:
            for seq in event["ids"].split(","):
                nack[kind][event["ssrc"],seq].append(at)
        else:
            q.check(kind in ("tx","rx"), "unknown event or malformed control packet")
            events = tx if kind=="tx" else rx
            ident = event["ssrc"], event["seq"], event["rtp"]
            q.check(ident not in events, "repeated RTP key in short session")
            events[ident] = dict(event,at=at)
    q.check(sorted(opened)==["false","true"],"one logger per peer required")
    q.check(rx.keys() <= tx.keys() and all(tx[k]["at"]<=r["at"] for k,r in rx.items()), "unmatched receive")
    # Each sealed task has one H264 media stream; RTX uses a separate SSRC.
    stamps = {r["rtp"] for r in frames}
    media = {s for (s,seq,ts),x in tx.items() if ts in stamps and x["marker"]=="1" and
             int(x["payload"]) and not int(x["pad"]) and x["pt"]=="96"}
    q.check(len(media)==1, "expected one negotiated H264 SSRC (PT96)")
    ssrc = media.pop()
    q.check(all((s==ssrc)==(x["pt"]=="96") and x["pt"] in ("96","97")
                for (s,seq,ts),x in tx.items()), "different media/RTX mapping")
    q.check(all(s==ssrc for block in nack.values() for s,_ in block), "wrong NACK stream")
    q.check(len({k[:2] for k in tx}) == len(tx),"wrapped sequence needs unwrapping")
    primary = defaultdict(list)
    received = defaultdict(list)
    counts = Counter()
    for k, x in tx.items():
        s,seq,stamp = k
        if not int(x["payload"]) or int(x["pad"]):
            continue
        if s==ssrc:
            primary[stamp].append(x)
            counts["original_tx"]+=1
            if k in rx:
                received[stamp].append((rx[k]["at"],seq,k))
            else:
                counts["original_unseen"]+=1
        elif k in rx:
            r = rx[k]
            osn = r["osn"]
            q.check(osn!="-" and (ssrc,osn,stamp) in tx, "RTX without in-session original")
            orig = tx[ssrc,osn,stamp]
            q.check(int(x["payload"])==int(orig["payload"])+2, "RTX size mismatch")
            received[stamp].append((r["at"],osn,k))
            counts["copies_rx"]+=1
        else:
            counts["copies_unseen"]+=1
    # Do not impute a lost outgoing RTX's original sequence number.
    for f in frames:
        stamp = f["rtp"]
        sends = primary[stamp]
        q.check(bool(sends),"missing original tx")
        f.update(first_tx_us=min(x["at"] for x in sends),last_tx_us=max(x["at"] for x in sends))
        f["submit_first_tx_us"] = f["first_tx_us"]-f["submit_us"]
        f["first_tx_first_rx_us"] = f["first_rx_us"]-f["first_tx_us"]
        f["tx_span_us"] = f["last_tx_us"]-f["first_tx_us"]
        for field in ("seq","original_tx_us","original_rx_us","first_nack_tx_us","first_nack_rx_us",
                      "last_nack_rx_us","nack_tx_count","nack_rx_count","copy_tx_us","probe",
                      "tx_to_nack_us","first_nack_tx_to_first_rx_us","first_nack_to_copy_us",
                      "last_nack_to_copy_us","copy_to_rx_us"):
            f[field]=NA
        events=[r for r in received[stamp] if r[0]==f["last_rx_us"]]
        if len(events)!=1:
            f["tail"]="ambiguous" if events else "unmatched"
            continue
        at,seq,k=events[0]
        key=ssrc,seq,stamp
        x=tx[k]
        orig=tx[key]["at"]
        f.update(seq=seq,original_tx_us=orig,original_rx_us=rx[key]["at"] if key in rx else NA)
        if k==key:
            f["tail"]="original"
            continue
        sent=[a for a in nack["nack_tx"][ssrc,seq] if orig<=a<=x["at"]]
        arrived=[a for a in nack["nack_rx"][ssrc,seq] if orig<=a<=x["at"]]
        f.update(nack_tx_count=len(sent),nack_rx_count=len(arrived),copy_tx_us=x["at"],
                 probe=x["probe"],copy_to_rx_us=at-x["at"])
        if any(a<at and osn==seq for a,osn,_ in received[stamp]):
            f["tail"]="duplicate"
        elif x["probe"]!="-1":
            f["tail"]="probe"
        elif not sent or not arrived:
            f["tail"]="unrequested"
        else:
            q.check(sent[0]<=arrived[0], "NACK before request")
            f.update(tail="requested_copy",first_nack_tx_us=sent[0],first_nack_rx_us=arrived[0],
                     last_nack_rx_us=arrived[-1],tx_to_nack_us=sent[0]-orig,
                     first_nack_tx_to_first_rx_us=arrived[0]-sent[0],first_nack_to_copy_us=x["at"]-arrived[0],
                     last_nack_to_copy_us=x["at"]-arrived[-1])
    by_id = {f["frame"]:f for f in frames}
    for f in frames:
        prior = by_id.get(f["later_frame_id"])
        f["prior_tail"]=prior["tail"] if prior else NA
    return {k:counts[k] for k in ("original_tx","original_unseen","copies_rx","copies_unseen")}


def analyze(version, name, revision):
    roster,seal=q.roster_and_seal()
    q.VERSIONS={version:(name+"-24",revision)}
    details=[]
    totals=[]
    for sample in roster:
        folder=q.validated(version,sample["key"],seal,q.ROOT)
        counts,frames=p.analyze(sample,folder)
        wire=chronology(folder,frames)
        metrics,*_=q.measurements(folder)
        identity={k:sample[k] for k in ("key","family","route","mode")}
        details.extend(dict(**identity,**r) for r in frames)
        summary=dict(**identity,**counts,**wire)
        for k in ("verdict","visible_p95_us","deadline_us","timely","visible","issued","steady_fps","gap_p99_us","transport_bps","video_bps"):
            summary[k]=metrics[k]
        for tail in ("original","requested_copy","probe","unrequested","duplicate","ambiguous","unmatched"):
            summary["tail_"+tail]=sum(f["tail"]==tail for f in frames)
        motion=[f for f in frames if f["window"] in ("scroll","video")]
        slow=[f for f in motion if f["hold_us"]>p.FRAME_US]
        summary.update(motion=len(motion),long_hold=len(slow),
                       prior_overlap=sum(f["prior_overlap_us"]>0 for f in slow),
                       prior_copy=sum(f["prior_tail"]=="requested_copy" for f in slow))
        for field in ("submit_first_tx_us","first_tx_first_rx_us","tx_span_us","rx_span_us","hold_us"):
            summary["motion_p95_"+field]=q.p95([r[field] for r in motion])
        totals.append(summary)
    t.write_table(name+"-frames.tsv",details)
    t.write_table(name+"-summary.tsv",totals)
    print(len(totals),"tasks",len(details),"timed pictures")


if __name__=="__main__":
    analyze("R","wire",REV)
