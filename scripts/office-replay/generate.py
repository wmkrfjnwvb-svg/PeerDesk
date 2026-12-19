#!/usr/bin/env python3
"""Generate PeerDesk mixed office worlds from a JSON array on stdin."""
import argparse
import json
import re
import sys
from decimal import Decimal, ROUND_HALF_UP
from pathlib import Path


def scaled(row, key, factor):
    value = row.get(key)
    if type(value) not in (int, Decimal) or not 0 <= value <= (2**64 - 1) / factor:
        raise ValueError(f"invalid {key}")
    result = int((Decimal(value) * factor).to_integral_value(rounding=ROUND_HALF_UP))
    if result >= 2**64 or (result == 0 and (value or key == "rate_mbps")):
        raise ValueError(f"{key} outside supported range")
    return result


def render(row):
    if not isinstance(row, dict):
        raise ValueError("each entry must be an object")
    name = row.get("name")
    if not isinstance(name, str) or not re.fullmatch(r"[A-Za-z0-9_-][A-Za-z0-9_.-]{0,220}", name):
        raise ValueError("invalid name")
    for key in ("width", "height"):
        n = row.get(key)
        if type(n) is not int or not 0 < n <= 65535 or n % 2:
            raise ValueError(f"{key} must be a positive even u16")
    delay = scaled(row, "rtt_ms", 500)
    jitter = scaled(row, "jitter_ms", 1000)
    rate = scaled(row, "rate_mbps", 1000000)
    service = scaled(row, "decode_ms", 1000)
    encode = scaled({"encode_ms":row.get("encode_ms",7)}, "encode_ms", 1000)
    if not encode:
        raise ValueError("empty encoder time")
    decode = f"decode_time service/{service}\n" if service else ""
    return name, f"""world 1
name {name}
width {row['width']}
height {row['height']}
fps 60
codec h264
byte_model default
encode_time openh264-office/{encode}
{decode}rng_layout 1
seed 1
estimator frame-v1
profile stable
policy office
start_bps 1000000
max_bps 30000000
pacing 0
fec rs
start_probe 1
probe_ids 1
phases 12
phase.0 action=idle frames=120
phase.1 action=scrolling frames=60
phase.2 action=dragging frames=30
phase.3 action=maximizing frames=12
phase.4 action=minimizing frames=12
phase.5 action=idle frames=30
phase.6 action=typing frames=30
phase.7 action=scrolling frames=30
phase.8 action=dragging frames=30
phase.9 action=maximizing frames=12
phase.10 action=minimizing frames=12
phase.11 action=idle frames=120
links 1
link.0 at=0 delay_us={delay} jitter_us={jitter} fifo_jitter=1 batch_us=0 loss_permille=0 rate_bps={rate} max_queue_us=200000 up=1 spikes=- doze=- busy=-
"""


def main():
    cli = argparse.ArgumentParser(description=__doc__, epilog="Fields: name, width, height, rtt_ms (base RTT), optional encode_ms (median), decode_ms, rate_mbps, jitter_ms")
    cli.add_argument("directory", type=Path)
    directory = cli.parse_args().directory
    try:
        rows = json.load(sys.stdin, parse_float=Decimal)
        if not isinstance(rows, list):
            raise ValueError("expected a JSON array")
        worlds = {}
        for row in rows:
            name, body = render(row)
            if name in worlds:
                raise ValueError(f"duplicate name: {name}")
            worlds[name] = body
        directory.mkdir(parents=True, exist_ok=True)
        for name, body in worlds.items():
            path = directory / (name + ".world")
            if path.is_symlink():
                raise ValueError(f"refusing symlink: {path}")
            path.write_text(body, encoding="utf-8")
    except (ValueError, OSError, ArithmeticError) as exc:
        cli.error(str(exc))


if __name__ == "__main__":
    main()
