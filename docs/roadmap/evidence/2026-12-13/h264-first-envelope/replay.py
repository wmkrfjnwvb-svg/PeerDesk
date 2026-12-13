"""从仓库根目录重建合成输入并比较低复杂度 Baseline 和 Main。"""
from pathlib import Path
import subprocess
import sys

p = Path(sys.argv[1]).resolve()
worlds = Path("crates/e2e/bench/user-startup-2026-12-10/worlds")
base = (worlds / "cc66a4eff8ad467f.world").read_text()
prefix = base.split("phases 1")[0].replace(
    "name wan-linux-slow-software", "name wan-linux-slow-software-postvisible-switch"
).replace("rng_layout", "decode_time fixed/50013\nrng_layout")
link = base.split("link.0 at=0 ")[1]
paths = {
    "modest": [(0,700), (1000,1000)],
    "bounce": [(0,700), (1000,20000), (1600,700)],
    "rise": [(0,700), (1000,20000)],
    "fall": [(0,20000), (500,700)],
    "narrow": [(0,700)],
    "early": [(0,20000)],
    "late": [(0,20000)],
    "type": [(0,20000)],
    "1000000": [(0,1000)],
    "weak": [(0,500)],
    "loss": [(0,1250)],
    "batches": [(0,1250)],
}

for name, rates in paths.items():
    start = 60 if name == "late" else 1
    total = 120 if name in ("1000000","weak","loss","batches") else 300
    action, length = ("typing",2) if name == "type" else ("switching",1)
    if name == "type":
        total = 90
    text = prefix + f"""phases 3
phase.0 action=idle frames={start}
phase.1 action={action} frames={length}
phase.2 action=idle frames={total-start-length}
links {len(rates)}
"""
    for index, (ms, kbps) in enumerate(rates):
        params = link.replace("rate_bps=20000000", f"rate_bps={1000*kbps}")
        if name == "loss":
            params = params.replace("loss_permille=0", "loss_permille=100")
        if name == "batches":
            params = params.replace("batch_us=0", "batch_us=20000")
        text += f"link.{index} at={1000*ms} " + params
    world = p / f"{name}.world"
    world.write_text(text)
    if len(sys.argv)==2:
        for mode in ("low", "main"):
            subprocess.run([p/f"trace-{mode}", "--departures", "--encode", world, p/f"{mode}-{name}"], check=True, stdout=subprocess.DEVNULL)
