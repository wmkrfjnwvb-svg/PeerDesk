"""Generate eight additional 60 Hz office inputs without changing the 30 Hz suite."""
import argparse
import csv
import hashlib
from dataclasses import replace
from pathlib import Path

import seeds


PAIRED = ("work", "lan", "wan", "step", "loss")
BASE = {case.name: case for case in seeds.CASES}
# Motion runs through the 3.5 s recovery until 7 s, then leave 3.2 s for refinement.
RECOVERY = (("scrolling", 120), ("dragging", 150), ("scrolling", 90),
            ("dragging", 60), ("idle", 192))
# No static tail: measure unfinished work as well as completed frames.
SUSTAINED = (("scrolling", 180), ("dragging", 180)) * 2 + (("scrolling", 180),)
CASES = tuple(
    replace(BASE[key], phases=tuple((action, frames * 2) for action, frames in BASE[key].phases))
    for key in PAIRED
) + (
    replace(BASE["recovery"], phases=RECOVERY, issue="回升后继续拖动和滚动"),
    *(replace(BASE["decode"], name=f"decode-{ms}", issue=f"持续运动与 {ms} ms 解码下限",
              phases=SUSTAINED, decode=ms * 1000) for ms in (40, 67)),
)


def render(case, name):
    # Case.render owns the common world grammar. Override only its two fixed headers.
    lines = case.render().splitlines()
    lines[lines.index(f"name hist-{case.name}")] = f"name {name}"
    lines[lines.index("fps 30")] = "fps 60"
    return ("\n".join(lines) + "\n").encode("ascii")


def generate(out):
    out.mkdir(parents=True, exist_ok=True)
    if any(out.iterdir()):
        raise ValueError("use an empty output directory")
    worlds = out / "worlds"
    worlds.mkdir()
    with (out / "manifest.csv").open("x", encoding="utf-8", newline="") as dst:
        writer = csv.writer(dst, lineterminator="\n")
        writer.writerow(["name", "kind", "issue", "sources", "frames", "fps", "seed", "sha256"])
        for case in CASES:
            name = f"stress60-{case.name}"
            data = render(case, name)
            with (worlds / (name + ".world")).open("xb") as f:
                f.write(data)
            writer.writerow([name, "synthetic", case.issue, case.source,
                             sum(n for _, n in case.phases), 60, case.seed, hashlib.sha256(data).hexdigest()])


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--out", type=Path, required=True)
    args = cli.parse_args()
    try:
        generate(args.out)
    except (OSError, ValueError) as e:
        cli.error(str(e))
    print(f"{len(CASES)} worlds: {args.out / 'worlds'}")
