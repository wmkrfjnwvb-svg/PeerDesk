"""Compare office startup and first direct probe on the same roster and display phases."""
import sys
from pathlib import Path
sys.path.insert(0,str(Path(__file__).resolve().parent))
import feedback_bits as f
from feedback_bits import q, t

ARMS = {"R16":("sparse16-24","dafb103f6ee8ce8f292b790f9d6d973149d2f4c1"),
        "E18":("elapsed18-24","aa7349c705b7d2e396429d50dcd4f228ccd57fdf")}


def controls(root):
    actions = [q.parse(line) for line in (root/"phase-00/timing.txt").read_text().splitlines() if line.startswith("action ")]
    if not actions:
        return {}
    def get(span):
        return [int(a[span])-int(a["issued_us"]) for a in actions if a[span]!="NA"]
    injected, acked = get("injected_us"), get("ack_us")
    budget = int(next(q.read(root/"metrics.tsv"))["r_us_initial"])+80000
    return dict(issued=len(actions), injected=len(injected), inject_p95_us=q.p95(injected),
                inject_late=sum(i>budget for i in injected), acked=len(acked),
                ack_p95_us=q.p95(acked), ack_max_us=max(acked,default="NA"))


def focus(root):
    rtc = list(q.read(root/"rtc.tsv"))
    origin = next(int(r["world_us"]) for r in rtc if r["event"]=="trace_start")
    wire = [dict(q.parse(r["value"]),at=int(r["world_us"])-origin) for r in q.read(root/"wire.tsv") if r["host"]=="true" and r["value"].startswith("sim_wire=bwe_delay ")]
    focus = [r for r in wire if 3000000<=r["at"]<6000000]
    accepted = [r for r in q.read(root/"accepted.tsv") if 4000000<=int(r["observed_us"])<6000000]
    slots = [r for p in range(16) for r in q.read(root/f"phase-{p:02}"/"slots.csv",",")
             if 4000000<=int(r["at_us"])<6000000 and r["replaced"]=="1"]
    return dict(bwe_min_bps_3to6=min((int(r["bitrate_bps"]) for r in focus),default="NA"),
                frames_4to6=len(accepted), key_4to6=sum(r["class"]=="Key" for r in accepted),
                half_4to6=sum(r["scale"]=="Some(500)" for r in accepted),
                replaced_4to6=len(slots), unreadable_4to6=sum(not r["scene"] for r in slots))


def extra(arms,base,name):
    roster, seal = q.roster_and_seal()
    q.VERSIONS = arms
    rows = []
    for r in roster:
        if r["mode"]=="replay":
            continue
        for version in arms:
            root = q.validated(version,r["key"],seal,base)
            tag = {k:r[k] for k in ("key","family","mode","route")}
            rows.append(dict(**tag, version=version, **controls(root), **focus(root)))
    t.write_table(name+"-inputs.tsv",rows)


if __name__=="__main__":
    f.run(ARMS,"elapsed18")
    extra(ARMS,q.ROOT,"elapsed18")
