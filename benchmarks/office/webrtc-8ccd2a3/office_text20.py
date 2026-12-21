"""Validate the two builds on the text subset of entries 25–72. No new simulation."""
from pathlib import Path
import json
import sys

ROOT = Path(__file__).resolve().parent
sys.path.insert(0, str(ROOT))
from four_way import read, check, sha, p95
import action_chain as a
import office_pressure20 as desk

ARMS = {v:(name.replace("-24","-16"),rev)
        for v,name,rev in desk.ARMS if v in ("K12", "D19")}


def analyze(root):
    _, parent = a.q.roster_and_seal()
    a.q.VERSIONS = ARMS
    roster = [r for r in list(read(ROOT/"baseline-index.tsv"))[24:72] if r["mode"]=="text"]
    keys = [r["key"] for r in roster]
    check(len(set(keys))==len(keys)==16, "unexpected task selection")
    for v,(name,rev) in ARMS.items():
        path = root/name
        source = ROOT/name.replace("-16","-24")
        manifest = json.loads((path/"manifest.json").read_text())
        orig = json.loads((source/"manifest.json").read_text())
        check(sha(source/"manifest.json") == json.loads((source/"seal.json").read_text())["sha256"]
              and manifest["binary"]==orig["binary"] and orig["revision"]==rev
              and manifest["sdk"]==(desk.SDK19 if v=="D19" else desk.prior.sdk_sha(v))
              and manifest["keys"]==keys and sha(path/"paired.tsv")==manifest["paired_sha256"],
              "unmatched build or roster")
        paired=list(read(path/"paired.tsv"))
        check(len(paired)==16 and all(x[k]==r[k] for x,r in zip(paired, roster)
              for k in ("key","family","name","mode","route")), "task identity")
    out, pairs = [], []
    for original in roster:
        key=original["key"]
        ids={k:original[k] for k in ("key","family","name","route")}
        pixels, digits, timely = {}, {}, {}
        signature = None
        for v in ARMS:
            folder = a.q.validated(v,key,parent,root)
            rec = json.loads((folder/"receipt.json").read_text())
            check(set(rec["files"]) == {str(p.relative_to(folder)) for p in folder.rglob("*")
                  if p.is_file() and p.name!="receipt.json"}, "unsealed data")
            m, seen, schedule, bins, route = a.q.measurements(folder)
            check(m["verdict"] in ("fail","pass","unknown"), "missing verdict")
            deadline=m["deadline_us"]
            sig=schedule,bins,route,deadline
            check(route==original["route"] and (signature is None or signature==sig), "trace mismatch")
            signature=sig
            data=a.evidence(folder)
            actions=[r for p in range(16) for r in a.actions(folder,p,data,deadline)]
            check(seen=={(r["phase"],r["action_id"],r["issued_us"]):r["latency_us"]
                         for r in actions if r["visible_us"] is not None}
                  and len(actions)==int(m["issued"]), "pixel mismatch")
            pixels[v]=seen
            timely[v]={k for k,latency in seen.items() if latency<=deadline}
            digits[v]={}
            references={}
            for ref in read(folder/"text-reference.csv",","):
                scene=int(ref["scene"])
                source=data[0][scene]
                check(all(ref[k]==source[k] for k in ("revision","scroll_px","generated_us")),
                      "source and text reference disagree")
                keyline=(ref["top"],ref["expected"])
                references.setdefault(scene,[]).append(keyline)
            unmatched=0
            for p in range(16):
                for row in read(folder/f"phase-{p:02}"/"display.csv",","):
                    if row["checkpoint"]=="1" and int(row["elapsed_us"])==1_000_000:
                        scene=int(row["expected"])
                        source=data[0][scene]
                        lines=references[scene]
                        check(len(lines)==len({x[0] for x in lines})==6, "incomplete reference")
                        if int(row["held_us"])==0:
                            unmatched+=1
                            continue
                        check(int(row["held_us"])>0, "negative exposure")
                        i=(p,scene,source["action_id"],source["revision"],source["scroll_px"],
                           tuple(sorted(lines)))
                        check(i not in digits[v] and int(row["critical_digits"])==48,"bad checkpoint")
                        digits[v][i]=int(row["critical_errors"])
            check(unmatched==0 and len(digits[v])*48==int(m["critical_digits_1000000"])
                  and sum(digits[v].values())==int(m["critical_errors_1000000"]), "digit counts")
            origin,=(int(r["world_us"]) for r in read(folder/"rtc.tsv") if r["event"]=="trace_start")
            switches = desk.trace(folder, ids|dict(version=v),origin)[0] if v=="D19" else []
            fields=("issued","timely","visible","visible_p95_us","deadline_us","steady_fps",
                    "gap_p99_us","transport_bps","half_frames","idrs","critical_errors_1000000",
                    "critical_digits_1000000","verdict")
            out.append(dict(**ids,version=v,**{k:m[k] for k in fields},
                            configs_reduced=sum(bool(x["reduction_bps"]) for x in switches),
                            receipt=sha(folder/"receipt.json")))
        left,right=pixels.values()
        matched=left.keys() & right.keys()
        a1,b1=timely.values()
        d1,d2=digits.values()
        common=d1.keys() & d2.keys()
        pairs.append(dict(**ids,issued=len(actions),budget_us=deadline,
                          gained=len(b1-a1),lost=len(a1-b1),delta=len(b1)-len(a1),
                          seen_only_k12=len(left)-len(matched),seen_only_d19=len(right)-len(matched),
                          matched=len(matched),k12_common_p95_us=p95([left[k] for k in matched]),
                          d19_common_p95_us=p95([right[k] for k in matched]),
                          digits=len(common)*48,k12_errors=sum(d1[k] for k in common) if common else "NA",
                          d19_errors=sum(d2[k] for k in common) if common else "NA",k12_only=len(d1)-len(common),
                          d19_only=len(d2)-len(common)))
    return a.table(out),a.table(pairs)


if __name__=="__main__":
    table, paired=analyze(Path(sys.argv[1]))
    (ROOT/"text20-actions.tsv").write_text(table)
    (ROOT/"text20-pairs.tsv").write_text(paired)
