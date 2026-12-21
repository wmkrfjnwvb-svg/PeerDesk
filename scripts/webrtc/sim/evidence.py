"""Check QUIC signalling and the two native RTC endpoints of a measured run."""

import re

from inventory import check, read


def number(row, key):
    value = row.get(key)
    check(value and value.isascii() and value.isdecimal(), f"invalid {key} in connection evidence")
    return int(value)


def control(folder, needs_input, ipv6):
    # These are the QUIC peers' logical remote addresses on both routes.
    # Their lifetime counters include the ideal bootstrap, unlike network.tsv.
    sides = {}
    for row in read(folder / "control.tsv", "\t"):
        peer = row["peer"]
        check(None not in row and peer in ("host", "viewer") and peer not in sides,
              "unexpected QUIC endpoint")
        other = 2 if peer == "host" else 1
        remote = f"[2001:db8::{other}]:41522" if ipv6 else f"198.18.0.{other}:41522"
        check(row["scope"] == "including_bootstrap" and row["remote"] == remote,
              f"incorrect QUIC binding: {peer}")
        # Pipe.messages counts one offer or answer and 1..128 candidates.
        # rtc_peer rejects embedded ICE candidates and empty local gathering.
        check(2 <= number(row, "signals") <= 129, f"invalid signalling count: {peer}")
        for key in ("quic_udp_sent_bytes", "quic_udp_received_bytes", "quic_sent_packets", "mtu"):
            check(number(row, key) > 0, f"missing QUIC traffic: {peer}/{key}")
        number(row, "quic_lost_packets")
        number(row, "rtt_us")
        sides[peer] = row

    check(len(sides) == 2, "missing QUIC endpoint")
    host, viewer = sides["host"], sides["viewer"]
    bound = number(host, "bound_us")
    check(bound == number(viewer, "bound_us") and bound < 15_000_000, "invalid QUIC setup time")
    check(host["input_resends"] == host["unacked"] == viewer["synthetic_release"] == "NA",
          "misassigned input counters")

    # Side.seq counts attempts, including oversized local rejects. A viewer
    # sends batches and retransmissions. The host ACKs each received batch,
    # including duplicates. Neither count equals the number of visible actions.
    sent, replies = number(viewer, "input_datagrams"), number(host, "input_datagrams")
    oversized = number(viewer, "local_oversize")
    check(replies <= sent - oversized and number(host, "local_oversize") <= replies,
          "inconsistent input datagrams")
    check(number(host, "synthetic_release") <= replies and number(viewer, "unacked") <= 32,
          "invalid input ledger")
    retries = number(viewer, "input_resends")
    if needs_input:
        check(replies > 0 and retries < sent, "missing input or receiver acknowledgement")
    else:
        check(sent == retries == number(viewer, "unacked") == 0, "unexpected input in passive run")
    return bound


def validate_connection(folder, needs_input, ipv6):
    """Verify the session and return the viewer's native decode rejection count."""
    bound = control(folder, needs_input, ipv6)
    route = [v for v in (folder / "run.txt").read_text(encoding="utf-8").split()
             if v.startswith("relay=")]
    check(route in (["relay=true"], ["relay=false"]), "missing or ambiguous RTC route")
    path = "path=relay" if route == ["relay=true"] else "path=direct"
    connected = set()
    started = decoded = moved = False
    origin = None
    last_rejection = last_push = None
    previous = bound
    last_action = rejected = 0
    for row in read(folder / "rtc.tsv", "\t"):
        at = number(row, "world_us")
        side, event, value = row["host"], row["event"], row["value"]
        check(at >= previous and side in ("true", "false") and value and None not in row,
              "invalid RTC timeline")
        previous = at
        if event == "state":
            check(value in ("new", "connecting", "connected", "disconnected"),
                  f"invalid or terminal RTC state: {value}")
            if value == "connected":
                connected.add(side)
            else:
                connected.discard(side)
        elif event == "trace_start":
            check(not started and side == "true" and value == "ideal_handshake"
                  and len(connected) == 2 and at <= bound + 15_000_000,
                  "invalid RTC trace start")
            started = True
            origin = at
        elif event == "refresh":
            check(side == "true" and value == "native", "invalid native refresh")
        elif event == "unconnected":
            check(started and side == "true" and side not in connected
                  and re.fullmatch(r"source=[1-9][0-9]*", value), "invalid offline offer")
        elif event == "push_rejected":
            push = re.fullmatch(
                r"trace_us=([0-9]+) source=[1-9][0-9]* changed=(?:true|false) "
                r"refresh=(?:None|Some\([1-9][0-9]*\)) previous_us=(?:None|Some\(([0-9]+)\))",
                value)
            check(started and side == "true" and side in connected and push
                  and int(push[1]) == at - origin
                  and (last_rejection is None or last_rejection < at),
                  "invalid pre-broadcast rejection")
            # The simulator submits at most one sample per clock tick.
            # Repeated rejections can refer to the same successful push.
            # Reconnection does not clear that timestamp.
            prior = int(push[2]) if push[2] is not None else None
            if prior != last_push:
                check(prior is not None and origin <= prior < at
                      and (last_rejection is None or last_rejection < prior),
                      "invalid previous successful submission")
            last_rejection, last_push = at, prior
        elif event == "decoded":
            check(started and side == "false" and re.fullmatch(
                r"frame=[0-9]+ source=(?:None|Some\([0-9]+\)) rtp=[0-9]+ bytes=[1-9][0-9]* "
                r"decode_wall_us=[0-9]+ backend=\S.*", value), "invalid decoded picture")
            decoded = True
        elif event == "applied":
            action = re.fullmatch(r"id=([1-9][0-9]*) moved=(true|false)", value)
            check(started and side == "true" and needs_input and action
                  and int(action[1]) > last_action, "invalid RTC input receipt")
            last_action = int(action[1])
            moved |= action[2] == "true"
        elif event == "stats":
            # Short traces can end without periodic stats. The decoder also
            # uses this event type for an independent rejection counter.
            if value == "sim_decode_rejected=1":
                check(started and side == "false", "invalid decoder rejection")
                rejected += 1
            else:
                paths = [field for field in value.split() if field.startswith("path=")]
                check(started and paths == [path] and "sim_decode_rejected" not in value,
                      "inconsistent RTC statistics")
        else:
            raise ValueError(f"unknown RTC event: {event}")
    check(started and decoded, "missing RTC trace or viewer picture")
    check(not needs_input or moved, "missing input-induced source change")
    return rejected
