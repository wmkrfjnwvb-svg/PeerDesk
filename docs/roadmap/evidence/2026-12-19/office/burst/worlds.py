"""Rebuild the paired office scenarios without private recordings."""
from decimal import Decimal
import json
from pathlib import Path
import sys

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parents[5] / "scripts" / "office-replay"))
from generate import render


def build(row):
    name, kind, width, height, enc, dec, seed, settle, links = row
    at, delay, jitter, loss, rate, depth = links[0]
    _, text = render(dict(name=name, width=width, height=height,
                          rtt_ms=Decimal(delay)/500, jitter_ms=Decimal(jitter)/1000,
                          rate_mbps=Decimal(rate)/1000000,
                          encode_ms=Decimal(enc)/1000, decode_ms=Decimal(dec)/1000))
    text = text.replace("\nseed 1\n", f"\nseed {seed}\n")
    header, rest = text.split("\nphase.1 ", 1)
    middle = "phase.1 " + rest.split("phase.11 ", 1)[0]
    if kind != "mixed":
        actions = {"switch": ["maximizing", "minimizing"] * 5,
                   "drag": ["dragging"] * 10, "scroll": ["scrolling"] * 10}[kind]
        middle = "".join(f"phase.{i} action={a} frames=12\n"
                         for i, a in enumerate(actions, 1))
    body = header + "\n" + middle + f"phase.11 action=idle frames={settle}\nlinks {len(links)}\n"
    for i, (at, delay, jitter, loss, rate, depth) in enumerate(links):
        body += (f"link.{i} at={at} delay_us={delay} jitter_us={jitter} fifo_jitter=1 batch_us=0 "
                 f"loss_permille={loss} rate_bps={rate} max_queue_us={depth} up=1 spikes=- doze=- busy=-\n")
    return name, body


if __name__ == "__main__":
    target = Path(sys.argv[1])
    target.mkdir(parents=True, exist_ok=False)
    for case in json.loads((HERE / "cases.json").read_text()):
        name, text = build(case)
        with (target / (name + ".world")).open("x", newline="\n") as f:
            f.write(text)
