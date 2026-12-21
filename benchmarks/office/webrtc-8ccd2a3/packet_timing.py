"""Join recorded decoder input and output by RTP timestamp. No scoring changes."""
from pathlib import Path
import sys

sys.path.insert(0,str(Path(__file__).resolve().parent))
import four_way as q
import transport_trials as t

REV = "2b4a80602667cb4e88a2611e36bd8016d74a805c"
FRAME_US = 33334


def analyze(row, folder):
    rtc = list(q.read(folder/"rtc.tsv"))
    epoch = next(int(r["world_us"]) for r in rtc if r["event"] == "trace_start")
    decodes = [r for r in q.read(folder/"playout.tsv") if r["event"]=="decode"]
    called = {}
    rejected = 0
    invalid = 0
    offsets = set()
    for call in decodes:
        p = q.parse(call["value"])
        rtp = p["sim_playout"]
        q.check(rtp not in called,"duplicate decoder timestamp")
        entry = int(p["decode_in_us"])
        offsets.add(entry-int(call["world_us"]))
        rejected += int(p["decode_status"]) < 0
        if int(p["packet_valid"])==0 or p["packet_infos"]!=p["packet_valid"]:
            q.check("rx_first_us" not in p and "rx_last_us" not in p,"partial extrema")
            invalid += 1
            called[rtp] = None
            continue
        first, last = int(p["rx_first_us"]), int(p["rx_last_us"])
        q.check(first<=last<=entry,"inconsistent receiver time")
        called[rtp] = first,last,entry,int(p["packet_infos"])
    q.check(len(offsets)==1,"decode and simulation clocks disagree")
    offset = offsets.pop()
    outputs = {}
    source_ids = {}
    seen = set()
    for r in rtc:
        if r["event"]!="decoded":
            continue
        picture = q.parse(r["value"])
        rtp = picture["rtp"]
        fid = int(picture["frame"])
        q.check(rtp in called and rtp not in seen and fid not in outputs, "ambiguous output")
        seen.add(rtp)
        source_ids[fid] = picture["source"]
        outputs[fid] = (rtp,int(r["world_us"])-epoch)
    inputs = [r for r in q.read(folder/"sources.csv",",") if r["source"]]
    sources = {r["source"]:r for r in inputs}
    q.check(len(sources) == len(inputs), "ambiguous generated source")
    q.check(rejected == 0, "audit rejections separately before joining outputs")
    accepted = list(q.read(folder/"accepted.tsv"))
    first_source = {}
    frames = {}
    for r in accepted:
        fid = int(r["frame"])
        q.check(fid not in frames,"duplicate accepted id")
        frames[fid] = r
        first_source.setdefault(r["source"], fid)
    q.check(set(outputs)<=set(frames),"unmatched output id")
    sums = dict(accepted=len(frames), decode_calls=len(called), decode_rejected=rejected,
                bad_packet_metadata=invalid, calls_without_picture=len(called)-len(seen),
                output_frames=len(outputs), accepted_without_output=len(frames)-len(outputs),
                clock_offset_us=offset)
    records = {}
    for fid, (rtp,out_us) in outputs.items():
        q.check(source_ids[fid]=="Some("+frames[fid]["source"]+")","source mismatch")
        if called[rtp] is None:
            continue
        first,last,entry,n = called[rtp]
        base = epoch+offset
        submit = int(frames[fid]["observed_us"])
        q.check(first >= base and out_us+base>=entry,"inconsistent output timestamp")
        records[fid] = dict(frame=fid,rtp=rtp,source=frames[fid]["source"],packets=n,
                            submit_us=submit,first_rx_us=first-base,last_rx_us=last-base,
                            entry_us=entry-base,output_us=out_us,submit_to_first_us=first-base-submit,
                            rx_span_us=last-first,hold_us=entry-last,entry_to_output_us=out_us+base-entry,
                            submit_to_output_us=out_us-submit)
    sums["first_before_observer"] = sum(r["submit_to_first_us"] < 0 for r in records.values())
    for fid, r in records.items():
        previous = records.get(fid-1)
        r["prior_later_us"] = ("NA" if previous is None else
                               max(0, previous["last_rx_us"]-r["last_rx_us"]))
        source = sources[r["source"]]
        generated = int(source["generated_us"])
        r["window"]="rest"
        if first_source[r["source"]]==fid:
            if source["kind"]=="scrolling":
                r["window"]="scroll"
            elif row["mode"]=="marker" and row["family"]!="other" and 7000000<=generated<9000000:
                r["window"]="video"
    # A single late frame can precede many consecutive timely packets.
    # Reset at new keys and missing output ids. This tests temporal overlap,
    # not a bitstream dependency or a causal network loss.
    latest = None
    for fid in sorted(records):
        r = records[fid]
        r["class"] = frames[fid]["class"]
        r["au_bytes"] = int(frames[fid]["au_bytes"])
        if r["class"] == "Key" or (fid-1) not in records:
            latest = None
        earlier = latest is not None and latest["last_rx_us"] > r["last_rx_us"]
        r["later_frame_id"] = latest["frame"] if earlier else "NA"
        r["later_frame_class"] = latest["class"] if earlier else "NA"
        r["prior_overlap_us"] = max(0,min(r["entry_us"],latest["last_rx_us"])-r["last_rx_us"]) if earlier else 0
        r["residual_us"] = r["hold_us"]-r["prior_overlap_us"]
        if not earlier:
            latest = r
    return sums, [records[f] for f in sorted(records)]


def main():
    roster,seal=q.roster_and_seal()
    q.VERSIONS={"Q":("packet-24",REV)}
    details=[]
    totals=[]
    for sample in roster:
        folder=q.validated("Q",sample["key"],seal,q.ROOT)
        counts,frames=analyze(sample,folder)
        metrics,*_=q.measurements(folder)
        identity={k:sample[k] for k in ("key","family","route","mode")}
        for r in frames:
            details.append(dict(**identity,**r))
        summary=dict(**identity,**counts)
        for k in ("verdict","visible_p95_us","deadline_us","timely","visible","issued","steady_fps","gap_p99_us","transport_bps","video_bps"):
            summary[k]=metrics[k]
        for window in ("all","scroll","video"):
            items=[r for r in frames if window=="all" or r["window"]==window]
            summary[window+"_count"]=len(items)
            for field in ("packets","rx_span_us","hold_us","entry_to_output_us","residual_us"):
                summary[window+"_p95_"+field]=q.p95([r[field] for r in items])
            for field in ("submit_to_first_us","submit_to_output_us"):
                summary[window+"_p95_"+field]=(q.p95([r[field] for r in items])
                    if all(r["submit_to_first_us"]>=0 for r in items) else "NA")
            pairs=[r for r in items if r["prior_later_us"]!="NA"]
            summary[window+"_with_prior"]=len(pairs)
            summary[window+"_prior_later"]=sum(r["prior_later_us"]>0 for r in pairs)
            summary[window+"_long_hold"]=sum(r["hold_us"]>FRAME_US for r in items)
            slow = [r for r in items if r["hold_us"]>FRAME_US]
            summary[window+"_overlap"]=sum(r["prior_overlap_us"]>0 for r in slow)
            summary[window+"_overlap_gt_frame"]=sum(r["prior_overlap_us"]>FRAME_US for r in slow)
            summary[window+"_overlap_refine"]=sum(r["later_frame_class"]=="Refine" for r in slow)
            summary[window+"_long_hold_prior_later"]=sum(
                r["prior_later_us"]>0 and r["hold_us"]>FRAME_US for r in pairs)
        totals.append(summary)
    t.write_table("packet-frames.tsv",details)
    t.write_table("packet-summary.tsv",totals)
    print(len(totals),"tasks",len(details),"timed output frames")


if __name__=="__main__":
    main()
