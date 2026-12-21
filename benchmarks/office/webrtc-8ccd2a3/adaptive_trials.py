"""Verify observed feedback selection alongside the native and disabled controls."""
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
from wire_trials import ARMS, t, q

ARMS = dict(ARMS, U=("mask-24","c21b05d0792312c9459c568f7fbaa03265736ea9"))

if __name__ == "__main__":
    roster,seal=q.roster_and_seal()
    t.ARMS.update(ARMS)
    t.run(q.ROOT,"adaptive-trials.tsv","RSU",roster,seal)
    rows=[]
    for sample in roster:
        folder=q.validated("U",sample["key"],seal,q.ROOT)
        rtc=list(q.read(folder/"rtc.tsv"))
        epoch=next(int(r["world_us"]) for r in rtc if r["event"]=="trace_start")
        identity={k:sample[k] for k in ("key","family","route","mode")}
        decodes=[q.parse(z["value"]) for z in q.read(folder/"playout.tsv") if z["event"]=="decode"]
        identity.update(decode_calls=len(decodes),rejected=sum(int(z["decode_status"])<0 for z in decodes))
        for r in rtc:
            if r["event"]!="stats" or r["host"]!="true":
                continue
            x=q.parse(r["value"])
            obs={k:int(x[k]) for k in ("repair_samples","repair_reports","repair_missing",
                 "repair_allocation","repair_on","repair_off")}
            rows.append(dict(**identity,at_us=int(r["world_us"])-epoch,**obs))
    t.write_table("adaptive-stats.tsv",rows)
