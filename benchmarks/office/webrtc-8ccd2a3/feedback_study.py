"""Compare a fixed control against a separately sealed feedback run and its repeat."""
from pathlib import Path
import sys

sys.path.insert(0,str(Path(__file__).resolve().parent))
import ccfb_trials as c
from ccfb_trials import t,q,ARMS

X=("spacing-24","2736658420d6689b5fdd917552a7483e12d1e5d2")
Y=("readable-24","aa17e6705750ab688a419a505ef114ead12ac16b")


def run(arms,out):
    roster,seal=q.roster_and_seal()
    t.ARMS.update(W=c.W,X=X,Y=Y)
    t.run(q.ROOT,out+"-trials.tsv",arms,roster,seal)
    rows=[]
    for sample in roster:
        for version in arms:
            folder=q.validated(version,sample["key"],seal,q.ROOT)
            fields={k:sample[k] for k in ("key","family","mode","route")}
            x=c.startup(folder,version)
            reverse=1 if sample["route"]=="direct" else 4
            link=next(r for r in q.read(folder/"network.tsv") if int(r["route"])==reverse)
            x["viewer_reverse_media_bytes"]=link["media_wire_bytes"]
            rtc=list(q.read(folder/"rtc.tsv"))
            epoch=next(int(e["world_us"]) for e in rtc if e["event"]=="trace_start")
            replies=[int(e["world_us"])-epoch for e in q.read(folder/"wire.tsv")
                     if e["value"].startswith("sim_wire=ccfb_rx ")]
            x["second_feedback_rx_us"]=replies[1] if len(replies)>1 else "NA"
            rows.append(dict(**fields,version=version,**x))
    t.write_table(out+"-startup.tsv",rows)


if __name__=="__main__":
    c.run(q.ROOT/"feedback-repeat","ccfb-repeat")
    run("WX","spacing")
    run("WY","readable")
