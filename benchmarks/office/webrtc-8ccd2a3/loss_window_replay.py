"""Read-only replay of the M159 RFC 8888 byte-loss ceiling for order-24/a56*.

Run: python3 -B loss_window_replay.py /path/to/order-24/runs/a56*

Only TSV metadata is used. No RTP/RTCP contents, network access or simulator.
The capture does not include the feedback bitmap, transport sequence numbers,
or the actual GCC branch. Reconstructed ranges and the instantaneous ceiling
are a consistency check, not direct observation of internal controller state.
"""
import argparse
import csv
from dataclasses import dataclass
from math import floor
from pathlib import Path
from statistics import median


REVISION = "e4a7ca72d35873b589b3b5cb85bb016c60b2534d"
WINDOW = 15


def require(condition, reason):
    if not condition:
        raise ValueError(reason)


def read(root, name):
    with (root / name).open(encoding="utf-8", newline="") as stream:
        yield from csv.DictReader(stream, delimiter="\t")


def fields(value):
    return dict(s.split("=", 1) for s in value.split() if "=" in s)


@dataclass
class Packet:
    tx: int
    ssrc: int
    seq: int
    payload_and_padding: int
    rx: int = -1
    size: int = 0


def trace(root, cutoff):
    packets, ids, reports, responses = [], {}, [], []
    for line in read(root, "wire.tsv"):
        t = int(line["world_us"])
        data = fields(line["value"])
        event = data["sim_wire"]
        if event == "ccfb_rx" and len(responses) < len(reports):
            responses.append((t, int(data["rtcp_bytes"])))
            if reports[-1][0] == cutoff and len(responses) == len(reports):
                break
        if event == "ccfb_tx" and t <= cutoff:
            reports.append((t, int(data["rtcp_bytes"])))
        if event not in ("tx", "rx") or t > cutoff + 1_000:
            continue
        key = int(data["ssrc"]), int(data["seq"])
        if event == "tx":
            if t > cutoff:
                continue
            require(line["host"] == "true" and key not in ids,
                    "unsupported reverse stream, retransmission on same SSRC or wrap")
            ids[key] = len(packets)
            packets.append(Packet(t, *key, int(data["payload"]) + int(data["pad"])))
        elif key in ids and packets[ids[key]].rx < 0:
            # The logger can also emit recovered copies. Validate the first
            # arrival independently against the actual simulated datagram.
            packets[ids[key]].rx = t
    require(reports and reports[-1][0] == cutoff, "missing cutoff CCFB transmission")
    require(len(reports) == len(responses), "CCFB count mismatch")
    for i, ((tx, n), (rx, m)) in enumerate(zip(reports, responses)):
        require(n == m and tx <= rx and (i == 0 or responses[i - 1][0] < tx),
                f"ambiguous or overlapping CCFB exchange at {tx}")
    require(packets and all(p.rx >= p.tx for p in packets),
            "incomplete arrivals by cutoff feedback, unsupported trace")
    return packets, reports, responses[-1][0]


def match_datagrams(root, packets, cutoff):
    # Simulation IDs are not RTP sequence numbers. Match in sender order
    # using both timestamps. Refuse a second possible ordered matching.
    wire = []
    for line in read(root, "datagrams.tsv"):
        if (line["measured"], line["route"], line["kind"]) != ("1", "0", "media"):
            continue
        t = int(line["send_us"])
        if t > cutoff:
            break
        require(line["result"] == "delivered", "requires a lossless direct trace")
        wire.append((t, int(line["observed_us"]), int(line["bytes"])))

    def ordered(indices, events):
        matches = []
        for p in events:
            for i in indices:
                tx, rx, size = wire[i]
                if (tx, rx) == (p.tx, p.rx) and 58 <= size - p.payload_and_padding <= 82:
                    matches.append(i)
                    break
            else:
                raise ValueError(f"unmatched datagram for RTP seq {p.seq} at {p.tx}")
        return matches

    indices = range(len(wire))
    first = ordered(iter(indices), packets)
    last = ordered(reversed(indices), reversed(packets))
    require(first == last[::-1], "ambiguous packet-to-datagram mapping")
    for p, i in zip(packets, first):
        # M159 TransportFeedbackAdapter::AddPacket uses RTP + transport
        # overhead. This run's datagram size additionally includes 10 B.
        p.size = wire[i][2] - 10
    print(f"RTP matched={len(first)} other forward datagrams={len(wire)-len(first)}")
    print("Assumed direct IPv4, 58..82 B wire overhead, GCC size=wire bytes minus 10 B.")


def feedback(packets, reports):
    # CongestionControlFeedbackTracker: advance per SSRC, reopening a range
    # for late arrivals. Include the marker triggering a same-tick report.
    streams = {}
    for i, p in enumerate(packets):
        group = streams.setdefault(p.ssrc, {})
        require(not group or p.seq == next(reversed(group)) + 1,
                "RTP sequence gap or wrap in sender log")
        group[p.seq] = i
    next_seq, done, reported_lost = {}, set(), set()
    previous, ties = -1, 0
    for t, length in reports:
        selected, predicted = set(), 12
        ties += sum(p.rx == t for p in packets) > 1
        for ssrc, group in streams.items():
            fresh = [s for s, i in group.items() if previous < packets[i].rx <= t]
            if not fresh:
                continue
            lo = min(min(fresh), next_seq.get(ssrc, min(fresh)))
            hi = max(max(fresh), next_seq.get(ssrc, 0) - 1)
            next_seq[ssrc] = hi + 1
            predicted += 8 + 4 * ((hi - lo + 2) // 2)
            selected.update(group[s] for s in range(lo, hi + 1) if group[s] not in done)
        require(predicted == length and selected, f"CCFB length/range mismatch at {t}")
        previous = t
        # ProcessCongestionControlFeedback also reports unmentioned packets
        # inside the transport sequence span as lost once. Received entries
        # leave the history, missing ones can later be corrected.
        batch = []
        for i in range(min(selected), max(selected) + 1):
            if i in done or (i not in selected and i in reported_lost):
                continue
            if i in selected and packets[i].rx <= t:
                done.add(i)
            else:
                reported_lost.add(i)
            batch.append((i, i in done))
        yield t, batch
    print(f"CCFB lengths matched={len(reports)} multi-arrival boundary ticks={ties}")
    print("Assumed send order=transport order, all arrivals at feedback tick included.")


@dataclass
class Observation:
    index: int
    feedback: int
    rate: float
    total: int
    lost: int


def observations(packets, reports):
    # LossBasedBweV2::PushBackObservation. A correction can remove a missing
    # packet only in the current partial observation. Count all report bytes.
    result, lost = [], {}
    start, total = None, 0
    for t, batch in feedback(packets, reports):
        if start is None:
            start = packets[batch[0][0]].tx // 1000
        for i, received in batch:
            total += packets[i].size
            if received:
                lost.pop(i, None)
            else:
                lost[i] = packets[i].size
        end = packets[batch[-1][0]].tx // 1000
        if end - start < 250:
            continue
        result.append(Observation(len(result), t, total * 8000 / (end - start),
                                  total, sum(lost.values())))
        if t == reports[-1][0]:
            print("Last closed window missing (RTP seq, later arrival us after feedback):",
                  [(packets[i].seq, packets[i].rx - t) for i in lost])
        start, total, lost = end, 0, {}
    require(len(result) >= WINDOW and result[-1].feedback == reports[-1][0],
            "cutoff must close an observation after a full 15-window history")
    return result[-WINDOW:]


def ceiling(history):
    # M159 CalculateAverageReportedByteLossRatio iterates the backing ring
    # in physical order. Its strict comparisons select the FIRST tied min.
    ring = sorted(history, key=lambda x: x.index % WINDOW)
    low = min(ring, key=lambda x: x.lost / x.total)
    high = max(ring, key=lambda x: x.lost / x.total)
    trim = high.rate < 2 * median(x.rate for x in ring) and low != high
    lost = total = 0
    print("index feedback_us bytes missing weighted_bytes weighted_missing excluded")
    for x in history:
        weight = 0.9 ** (history[-1].index - x.index)
        # DataSize multiplies a positive scalar with std::llround.
        size, missing = floor(x.total * weight + 0.5), floor(x.lost * weight + 0.5)
        excluded = trim and x in (low, high)
        print(x.index, x.feedback, x.total, x.lost, size, missing, int(excluded))
        if not excluded:
            total += size
            lost += missing
    ratio = lost / total
    print(f"Weighted reported loss={lost}/{total} ({ratio:.7%})")
    require(ratio > .05, "instantaneous loss ceiling inactive")
    return floor(100_000 / (ratio - .05) + .5)


def replay(root, cutoff):
    require(f"revision={REVISION}" in (root / "WEBRTC.lock").read_text().splitlines(),
            "unsupported WebRTC revision")
    run = fields((root / "run.txt").read_text())
    require(run["relay"] == run["ipv6"] == "false", "requires direct IPv4")
    answer = {row["event"]: row["value"] for row in read(root, "playout.tsv")}
    require(answer.get("ccfb_Answer") == "true" and answer.get("twcc_Answer") == "false",
            "expected RFC 8888 answer only")
    packets, reports, last_rx = trace(root, cutoff)
    match_datagrams(root, packets, cutoff)
    predicted = ceiling(observations(packets, reports))
    stats = [(int(r["world_us"]), int(fields(r["value"])["available_bps"]))
             for r in read(root, "rtc.tsv") if r["host"] == "true"
             and r["event"] == "stats" and "available_bps=" in r["value"]]
    before = [s for s in stats if s[0] < last_rx]
    after = [s for s in stats if s[0] >= last_rx]
    require(before and after, "missing adjacent sender statistics")
    print(f"Sender available_bps before={before[-1]} after={after[0]} (world_us, bps)")
    print(f"CCFB received_us={last_rx} calculated_bps={predicted} "
          f"observed_bps={after[0][1]} delta_bps={predicted - after[0][1]}")
    print("Metadata inference only. Feedback bitmaps, branch selection and exact "
          "rate-change instant are not logged. No replay of delay BWE or pacing.")
    return predicted == after[0][1]


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("run", type=Path, help="Unpacked a56* run directory")
    parser.add_argument("--cutoff-us", type=int, default=5_511_314,
                        help="CCFB transmission closing the target observation")
    args = parser.parse_args()
    try:
        raise SystemExit(0 if replay(args.run, args.cutoff_us) else 1)
    except (OSError, ValueError, KeyError, csv.Error) as error:
        parser.error(str(error))
