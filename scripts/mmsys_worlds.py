#!/usr/bin/env python3
"""Generate short, reproducible H.264 worlds for desktop_metrics or batch.

Example: python3 scripts/mmsys_worlds.py --out worlds --cases ms24-00098
    --pressure-mbps 20,50,100,300,1000 --fps 30,60,144,240,360 --seconds 4

Sources are additive. Comma-separated load options form a Cartesian product.
Only the paired capacity and loss changes in mmsys24 come from Microsoft's
emulated dataset. Like ms144, layout 1 uses a symmetric link, synthetic base
RTT and 0-3 ms added jitter per direction, with a 200 ms queue. Source FPS
controls desktop steps (including motion speed), not achieved display FPS.
The simulator uses floor(1,000,000 / fps) us per step. Use duration_us from
desktop_metrics for rates. Join manifest.csv to measurements by name.
"""
import argparse
import csv
from dataclasses import dataclass
from itertools import product
from math import prod
from pathlib import Path
import re

CATALOG = Path(__file__).resolve().parents[1] / "crates/e2e/traces/mmsys24"
ACTIONS = {"startup": ("idle",), "office": ("idle", "typing", "scrolling", "dragging"),
           "motion": ("video",)}
MAX_WORLDS = 4096
STEP_MS = 60


@dataclass
class Network:
    name: str
    source: str
    capacity_case: str
    loss_case: str
    split: str
    links: list  # (at_ms, rate_bps, loss_permille)


def number(value, label, low, high):
    if not value.isascii() or not value.isdecimal() or not low <= int(value) <= high:
        raise ValueError(f"{label} must be an integer in [{low}, {high}], got {value!r}")
    return int(value)


def size(value):
    if not re.fullmatch(r"[0-9]+x[0-9]+", value):
        raise ValueError(f"invalid size {value!r}")
    w, h = map(int, value.split("x"))
    if w % 2 or h % 2 or w < 320 or h < 240 or max(w, h) > 4096 or w * h > 4096 * 2304:
        raise ValueError(f"invalid H.264 size {value} (even sides up to 4096, minimum 320x240, area up to 4096x2304)")
    return w, h


def items(arg, parse=str):
    if arg is None:
        return []
    values = [parse(v.strip()) for v in arg.split(",")]
    if "" in values or len(values) != len(set(values)):
        raise ValueError(f"empty or duplicate entry in {arg!r}")
    return values


def columns(path, required):
    with path.open(encoding="utf-8", newline="") as f:
        reader = csv.DictReader(f, strict=True)
        fields = reader.fieldnames or []
        if not set(required.split()) <= set(fields) or len(fields) != len(set(fields)):
            raise ValueError(f"{path} needs distinct columns including {required}")
        for row in reader:
            if None in row or None in row.values():
                raise ValueError(f"{path}:{reader.line_num} wrong number of fields")
            yield row


def cases(folder):
    catalog = {}
    for row in columns(folder / "cases.csv", "case steps split"):
        name = row["case"]
        if not re.fullmatch(r"ms24-[0-9]{5}(?:-[a-z0-9]+)*", name) or name in catalog:
            raise ValueError(f"invalid or duplicate case {name!r}")
        if not re.fullmatch("[A-Za-z0-9_-]+", row["split"]):
            raise ValueError(f"{name} has invalid split")
        steps = number(row["steps"], name + " steps", 1, 10**7)
        catalog[name] = (steps * STEP_MS, row["split"])
    return catalog


def check_duration(catalog, selected, duration_ms):
    for name in sorted(selected):
        if name not in catalog:
            raise ValueError(f"unknown case {name}")
        if duration_ms > catalog[name][0]:
            raise ValueError(f"{name} too short for requested duration")


def profiles(folder, catalog, selected, duration_ms):
    check_duration(catalog, selected, duration_ms)
    links = {name: [] for name in selected}
    last = {}
    for row in columns(folder / "links.csv", "case at_ms rate_bps loss_permille"):
        name = row["case"]
        if name not in links:
            continue
        at = number(row["at_ms"], name + " at_ms", 0, catalog[name][0] - 1)
        if at % STEP_MS or (at <= last[name] if name in last else at != 0):
            raise ValueError(f"{name} needs increasing 60 ms steps starting at 0")
        last[name] = at
        rate = number(row["rate_bps"], name + " rate_bps", 0, 2**64 - 1)
        loss = number(row["loss_permille"], name + " loss_permille", 0, 1000)
        if at < duration_ms:
            links[name].append((at, rate, loss))
    missing = selected - last.keys()
    if missing:
        raise ValueError(f"missing links for {sorted(missing)}")
    return links


def mix(capacity, loss):
    # Hold each value until its next change. Apply simultaneous changes together.
    rates = {at: rate for at, rate, _ in capacity}
    losses = {at: p for at, _, p in loss}
    rate, p = rates[0], losses[0]
    result = []
    for at in sorted(rates.keys() | losses.keys()):
        rate, p = rates.get(at, rate), losses.get(at, p)
        if not result or result[-1][1:] != (rate, p):
            result.append((at, rate, p))
    return result


def from_catalog(args):
    catalog = cases(args.catalog)
    paired = list(catalog) if args.cases == "all" else items(args.cases)
    selected = set(paired)
    pairs = []
    for pair in items(args.mix):
        a, sep, b = pair.partition("+")
        if not sep or a == b:
            raise ValueError("mix requires two different cases: capacity_case+loss_case")
        pairs.append((a, b))
        selected.update((a, b))
    links = profiles(args.catalog, catalog, selected, args.seconds * 1000)
    for name in paired:
        yield Network(name, "mmsys24", name, name, catalog[name][1], links[name])
    for a, b in pairs:
        if catalog[a][1] != catalog[b][1]:
            raise ValueError(f"{a} and {b} must be in the same split")
        yield Network(f"synthetic-mix-{a}-{b}", "synthetic-mix", a, b, catalog[a][1],
                      mix(links[a], links[b]))


def networks(args):
    if args.cases is not None or args.mix is not None:
        yield from from_catalog(args)
    for mbps in items(args.pressure_mbps, lambda x: number(x, "pressure-mbps", 1, 1000)):
        yield Network(f"synthetic-pressure-{mbps}m", "synthetic-pressure", "", "", "",
                      [(0, mbps * 1_000_000, 0)])


def desktop_settings(args):
    if args.target_fps is None and args.quality is None and args.usage_mode is None:
        return [None]  # Keep archived names, world bytes and manifests unchanged.

    def choices(key, value, allowed):
        selected = items(value if value is not None else allowed[0])
        if not set(selected) <= set(allowed):
            raise ValueError(f"--{key} must be one of {', '.join(allowed)}")
        return selected

    return list(product(choices("target-fps", args.target_fps, ["auto", "30", "60", "144", "240", "360"]),
                        choices("quality", args.quality, ["auto", "smooth", "hd", "ultra", "original"]),
                        choices("usage-mode", args.usage_mode, ["everyday", "design"])))


# 2026-12-12 user sessions. The first encoded key picture and the session median
# of positive Content samples have different costs. Only aggregate timings are used.
ENCODER_PROFILES = {
    "win-dec12": ("qsv-cold", 207402, 8184),
    "linux-dec12": ("office-cold", 29577, 136787),
    "mac-dec12": ("office-cold", 51889, 8575),
}


def encoders(args):
    if args.encode_profile is None:
        return items("0" if args.encode_us is None else args.encode_us, lambda x: number(x, "encode-us", 0, 1_000_000))
    profiles = items(args.encode_profile)
    if not set(profiles) <= ENCODER_PROFILES.keys():
        raise ValueError("unknown encoder profile")
    return profiles


def world(net, fps, size_px, rtt, seed, workload, encode, ceiling, settings, seconds):
    w, h = size_px
    name = (f"{net.name}-{workload}-{w}x{h}-{fps}fps-rtt{rtt}-s{seed}"
            f"-enc{encode}-max{ceiling}-{seconds}s")
    policy = ["policy office"]
    if settings:
        target, quality, mode = settings
        name += f"-target{target}-{quality}-{mode}"
        policy = ["policy desktop", f"target_fps {target}", f"quality {quality}", f"usage_mode {mode}"]
    actions = ACTIONS[workload]
    row = dict(name=name, file=name + ".world", source=net.source,
               capacity_case=net.capacity_case, loss_case=net.loss_case, split=net.split,
               workload=workload, width=w, height=h, source_fps=fps, rtt_ms=rtt, seed=seed,
               encode_us=encode, max_bps=ceiling, seconds=seconds, phases=len(actions))
    if encode in ENCODER_PROFILES:
        shape, first, median = ENCODER_PROFILES[encode]
        model = f"{shape}/{first}/{median}"
        row.update(encode_profile=encode, first_encode_us=first, encode_us=median)
    else:
        model = f"openh264-office/{encode}" if encode else None
    if settings:
        row.update(target_fps=target, quality=quality, usage_mode=mode)
    lines = [f"# {net.source}, synthetic base RTT and jitter, requested source FPS",
             "world 1", f"name {name}", f"width {w}", f"height {h}", f"fps {fps}",
             "codec h264", "byte_model default"]
    if model:
        lines.append(f"encode_time {model}")
    lines.extend(["rng_layout 1", f"seed {seed}", "estimator frame-v1", "profile wireless",
                  *policy, f"start_bps {min(1_000_000, ceiling)}", f"max_bps {ceiling}",
                  "pacing 0", "fec rs", "start_probe 1", "probe_ids 1", f"phases {len(actions)}"])
    total = fps * seconds
    for i, action in enumerate(actions):
        frames = (i + 1) * total // len(actions) - i * total // len(actions)
        lines.append(f"phase.{i} action={action} frames={frames}")
    lines.append(f"links {len(net.links)}")
    for i, (at, rate, loss) in enumerate(net.links):
        # Layout 1 treats rate=0 as unlimited, so explicitly disconnect at zero.
        lines.append(f"link.{i} at={at * 1000} delay_us={rtt * 500} jitter_us=3000 "
                     f"fifo_jitter=0 batch_us=0 loss_permille={loss} rate_bps={rate} "
                     f"max_queue_us=200000 up={int(rate > 0)} spikes=- doze=- busy=-")
    return row, "\n".join(lines) + "\n"


def generate(args):
    sources = list(networks(args))
    if not sources:
        raise ValueError("select --cases, --mix or --pressure-mbps")
    loads = items(args.workload)
    if not set(loads) <= ACTIONS.keys():
        raise ValueError(f"workload must be one of {', '.join(ACTIONS)}")
    axes = [items(args.fps, lambda x: number(x, "fps", 4, 480)), items(args.sizes, size),
            items(args.rtt_ms, lambda x: number(x, "rtt-ms", 0, 2000)),
            items(args.seed, lambda x: number(x, "seed", 0, 2**64 - 1)), loads,
            encoders(args),
            items(args.max_bps, lambda x: number(x, "max-bps", 100_000, 1_000_000_000)),
            desktop_settings(args)]
    variants = prod(map(len, axes))
    count = len(sources) * variants
    if count > MAX_WORLDS or sum(len(n.links) for n in sources) * variants > 500_000:
        raise ValueError(f"split the matrix into batches of <= {MAX_WORLDS} worlds and <= 500000 links")
    args.out.mkdir(parents=True, exist_ok=False)
    with (args.out / "manifest.csv").open("x", encoding="utf-8", newline="") as f:
        for i, params in enumerate(product(sources, *axes)):
            row, text = world(*params, args.seconds)
            if i == 0:
                writer = csv.DictWriter(f, fieldnames=list(row), lineterminator="\n")
                writer.writeheader()
            (args.out / row["file"]).write_bytes(text.encode("ascii"))
            writer.writerow(row)
    print(f"Wrote {count} worlds and manifest.csv in {args.out}")


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--catalog", type=Path, default=CATALOG, help="folder with cases.csv and links.csv")
    p.add_argument("--out", type=Path, required=True, help="new output directory")
    p.add_argument("--cases", help="paired case IDs, or all")
    p.add_argument("--mix", help="synthetic pairs capacity_case+loss_case, same split only")
    p.add_argument("--pressure-mbps", help="synthetic constant link capacities in Mbps, loss-free")
    p.add_argument("--seconds", default="4", help="nominal whole seconds from the window start (4)")
    p.add_argument("--fps", default="30", help="source FPS (30)")
    p.add_argument("--target-fps", help="desktop sender target: auto,30,60,144,240,360")
    p.add_argument("--quality", help="desktop quality: auto,smooth,hd,ultra,original")
    p.add_argument("--usage-mode", help="desktop mode: everyday,design. Omit all three options for legacy worlds")
    p.add_argument("--sizes", default="1280x720", help="WIDTHxHEIGHT (1280x720)")
    p.add_argument("--rtt-ms", default="50", help="base RTT in ms (50)")
    p.add_argument("--seed", default="1", help="simulation seed (1)")
    p.add_argument("--workload", default="office", help="startup, office (default), motion")
    encoding = p.add_mutually_exclusive_group()
    encoding.add_argument("--encode-us", help="openh264-office median us, 0 disables modeled delay")
    encoding.add_argument("--encode-profile", help="cold then warm costs: win-dec12,linux-dec12,mac-dec12")
    p.add_argument("--max-bps", default="30000000", help="sender ceiling in bps (30000000)")
    args = p.parse_args()
    try:
        args.seconds = number(args.seconds, "seconds", 1, 120)
        generate(args)
    except (ValueError, OSError, csv.Error) as exc:
        p.error(str(exc))


if __name__ == "__main__":
    main()
