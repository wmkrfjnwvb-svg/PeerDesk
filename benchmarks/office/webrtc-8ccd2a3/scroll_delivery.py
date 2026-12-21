"""Use displayed pixel observations as the only positive evidence for an action."""
import sys
from pathlib import Path
from collections import Counter,defaultdict

sys.path.insert(0,str(Path(__file__).resolve().parent))
import feedback_study as f
from feedback_study import q,t


def diagnose(folder, sample):
    metrics,delays,ledger,*_=q.measurements(folder)
    source={r["action_id"]:r for r in q.read(folder/"sources.csv",",") if r["action_id"]}
    accepted=defaultdict(list)
    records={}
    for r in q.read(folder/"accepted.tsv"):
        accepted[r["source"]].append(r["frame"])
        records[r["frame"]]=r
    decoded={q.parse(x["value"])["frame"] for x in q.read(folder/"rtc.tsv") if x["event"]=="decoded"}
    q.check(decoded<=set(records),"missing decoded metadata")
    outcomes=Counter()
    delivered=Counter()
    unread=Counter()
    for phase in range(16):
        path=folder/f"phase-{phase:02}"
        shown=defaultdict(list)
        for r in q.read(path/"slots.csv",","):
            if r["sei_source"] and r["frame_id"]:
                q.check(records[r["frame_id"]]["source"]==r["sei_source"],"output identity mismatch")
                shown[r["sei_source"]].append(r)
        for aid,_,kind,issued in ledger:
            if kind!="scrolling":
                continue
            src=source.get(str(aid),{}).get("source","")
            units=accepted.get(src,[])
            slots=shown.get(src,[])
            delay=delays.get((phase,aid,issued))
            if delay is not None:
                status="timely" if delay<=metrics["deadline_us"] else "late"
            elif not src:
                status="no_unique_source"
            elif not units:
                status="not_accepted"
            elif not any(fid in decoded for fid in units):
                status="no_output"
            elif not slots:
                status="no_refresh"
            elif not any(x["scene"] for x in slots):
                status="unidentified"
            else:
                status="other_unconfirmed"
            outcomes[status]+=1
            if slots:
                scale=records[slots[0]["frame_id"]]["scale"]
                delivered[scale]+=1
                if status=="unidentified":
                    unread[scale]+=1
    q.check(sum(outcomes.values())==960,"unexpected marker roster")
    out={k:outcomes[k] for k in ("timely","late","no_unique_source","not_accepted","no_output",
                                "no_refresh","unidentified","other_unconfirmed")}
    for percent in (50,60):
        scale=f"Some({percent*10})"
        out[f"presented_{percent}"]=delivered[scale]
        out[f"unidentified_{percent}"]=unread[scale]
    return out


def run(versions, target):
    roster,seal=q.roster_and_seal()
    q.VERSIONS=versions
    rows=[]
    for sample in roster:
        if sample["mode"]!="marker" or sample["family"]=="other":
            continue
        for version in versions:
            folder=q.validated(version,sample["key"],seal,q.ROOT)
            x=diagnose(folder,sample)
            rows.append(dict(key=sample["key"],family=sample["family"],route=sample["route"],version=version,**x))
    t.write_table(target+"-scroll.tsv",rows)


if __name__=="__main__":
    run(dict(W=f.c.W,X=f.X,Y=f.Y),"feedback")
