"""Deterministic what-if simulation. No network measurements are made here.

run(frames, profile) takes encoded frames in submission order. Each input mapping
provides submit_ms (time ready for transmission), size_bytes (encoded payload),
decode_ms (observed service time), and optionally frame_id and keyframe. Only
mark independently decodable refresh frames as keyframes. The initial decoder
is assumed synchronized. After any missing packet we conservatively suppress
decoding through the next complete refresh, exclusive. Input must represent a
continuous stream, since missing source records cannot be inferred from IDs.

For each prefix access and backbone, configure <prefix>_mbps (decimal Mbit/s),
<prefix>_queue_ms (maximum wait before starting packet transmission, inclusive)
and optional <prefix>_delay_ms (constant one-way propagation, default 0).
packet_bytes (default 1200) is payload capacity. overhead_bytes per packet
(default 0) counts on both links. receiver_ready_ms (default 0) is the first
time the single decoder thread is available. All times are in milliseconds.

Output rows retain source fields. Per-link wait_ms is peak admitted packet
wait within the frame. end_ms is the last admitted packet's transmission end,
before propagation. These values may describe a partial frame. arrival_ms is
only for complete frames. latency_ms runs from submit to simulated decode end.
Unreached stages have null timing. status reports the first link with losses,
wait_keyframe for intact dependent frames, and decoded for usable frames.

Model limits: FIFO store-and-forward per packet, bursts at submit, fixed rates,
tail drops, no pacing, retries, FEC, cross traffic, display or codec feedback.
This is an open-loop projection. The transmitter keeps sending even when a
previous packet was lost. Decode service times are replayed, not remeasured.
"""

from math import isfinite


def _number(value, name, *, positive=False, integer=False):
    if (isinstance(value, bool) or not isinstance(value, (int, float))
            or not isfinite(value) or value < 0 or (positive and value == 0)
            or (integer and not isinstance(value, int))):
        raise ValueError(f"Invalid {name}: {value!r}")
    return value


class _Link:
    def __init__(self, profile, prefix):
        rate = prefix + "_mbps"
        queue = prefix + "_queue_ms"
        delay = prefix + "_delay_ms"
        self.ms_per_byte = 0.008 / _number(profile[rate], rate, positive=True)
        self.queue = _number(profile[queue], queue)
        self.delay = _number(profile.get(delay, 0), delay)
        self.free = 0.0

    def begin_frame(self):
        self.peak = None
        self.end = None
        self.drops = 0

    def send(self, time, wire_bytes):
        wait = max(0.0, self.free - time)
        # Allow roundoff at exact-capacity boundaries, e.g. two equal links.
        if wait > self.queue + 1e-9:
            self.drops += 1
            return None
        self.peak = wait if self.peak is None else max(wait, self.peak)
        self.end = self.free = max(time, self.free) + wire_bytes * self.ms_per_byte
        return self.end + self.delay

    def record(self, row, prefix):
        row[prefix + "_wait_ms"] = self.peak
        row[prefix + "_end_ms"] = self.end
        row[prefix + "_dropped_packets"] = self.drops


def run(frames, profile):
    """Return one projected row per submitted frame, including unusable frames."""
    access = _Link(profile, "access")
    backbone = _Link(profile, "backbone")
    mtu = _number(profile.get("packet_bytes", 1200), "packet_bytes",
                  positive=True, integer=True)
    overhead = _number(profile.get("overhead_bytes", 0), "overhead_bytes", integer=True)
    ready = _number(profile.get("receiver_ready_ms", 0), "receiver_ready_ms")
    synchronized = True
    previous = 0.0
    rows = []
    for index, source in enumerate(frames):
        submit = _number(source["submit_ms"], "submit_ms")
        if submit < previous:
            raise ValueError(f"Frame {index}: submit_ms decreased")
        previous = submit
        size = _number(source["size_bytes"], "size_bytes", positive=True, integer=True)
        decode = _number(source["decode_ms"], "decode_ms")
        key = source.get("keyframe", False)
        if key not in (False, True):
            raise ValueError(f"Frame {index}: keyframe must be boolean or 0/1")

        access.begin_frame()
        backbone.begin_frame()
        # FIFO and constant propagation preserve order at each hop, so the
        # same pass can schedule both links without a global event queue.
        for offset in range(0, size, mtu):
            wire = min(size - offset, mtu) + overhead
            forwarded = access.send(submit, wire)
            if forwarded is not None:
                backbone.send(forwarded, wire)

        row = dict(source)
        row.setdefault("frame_id", index)
        row.update(keyframe=bool(key), packet_count=(size + mtu - 1) // mtu,
                   arrival_ms=None, receiver_wait_ms=None, decode_end_ms=None,
                   latency_ms=None)
        access.record(row, "access")
        backbone.record(row, "backbone")
        if access.drops or backbone.drops:
            synchronized = False
            row["status"] = "drop_access" if access.drops else "drop_backbone"
        else:
            arrival = backbone.end + backbone.delay
            row["arrival_ms"] = arrival
            if synchronized or key:
                synchronized = True
                start = max(arrival, ready)
                ready = start + decode
                row.update(status="decoded", receiver_wait_ms=start - arrival,
                           decode_end_ms=ready, latency_ms=ready - submit)
            else:
                row["status"] = "wait_keyframe"
        rows.append(row)
    return rows
