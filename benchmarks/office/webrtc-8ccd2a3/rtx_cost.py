"""Join sent RTX to its received original-sequence header, including probes."""
from collections import defaultdict, Counter
import four_way as q


def cost(folder):
    tx, rtx, osns, nacks, original = {}, {}, {}, defaultdict(list), defaultdict(Counter)
    for row in q.read(folder/"wire.tsv"):
        e = q.parse(row["value"])
        at = int(row["world_us"])
        kind = e["sim_wire"]
        if kind == "nack_rx":
            for seq in e["ids"].split(","):
                nacks[e["ssrc"],seq].append(at)
            continue
        if kind not in ("tx","rx"):
            continue
        packet = e["ssrc"], e["seq"]
        if e["pt"] == "96" and int(e["payload"]):
            index = e["rtp"], e["seq"]
            if kind == "tx":
                q.check(index not in tx,"ambiguous media sequence")
                tx[index] = (packet,at,int(e["payload"]))
            else:
                original[index][at] += 1
        if e["pt"] == "97" and int(e["payload"]):
            if kind == "tx":
                q.check(packet not in rtx, "ambiguous RTX")
                rtx[packet] = (at,e["rtp"],int(e["payload"]),e["probe"]!="-1")
            elif e["osn"] != "-":
                value = (at,e["rtp"],e["osn"])
                q.check(osns.setdefault(packet,value) == value, "ambiguous OSN")
    payload = sum(size for _,_,size in tx.values())
    data = dict(media_bytes=payload, rtx_payload=0, probe_rtx=0, no_osn=0,
                unmatched_original=0, earlier_nack=0, earlier_nack_regular=0,
                original_pair_before_copy=0, earlier_nack_and_pair=0, no_prior_nack=0)
    for packet,(at,stamp,size,probe) in rtx.items():
        data["rtx_payload"] += size
        if probe:
            data["probe_rtx"] += size
        if packet not in osns:
            data["no_osn"] += size
            continue
        received, carried_ts, seq = osns[packet]
        q.check(received>=at and carried_ts==stamp,"bad RTX association")
        index = stamp,seq
        if index not in tx:
            data["unmatched_original"] += size
            continue
        media,sent,body = tx[index]
        q.check(sent <= at and size == body+2,"bad OSN/size")
        requested = any(sent<=n<=at for n in nacks[media])
        if requested:
            data["earlier_nack"] += size
            if not probe:
                data["earlier_nack_regular"] += size
        else:
            data["no_prior_nack"] += size
        # Two coincident media callbacks are indicative of an original
        # delivered to the native media and FlexFEC receivers, not proof.
        if any(n==2 and arrival<received for arrival,n in original[index].items()):
            data["original_pair_before_copy"] += size
            if requested:
                data["earlier_nack_and_pair"] += size
    return data
