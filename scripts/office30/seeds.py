"""Generate bounded synthetic H.264 tests from the public historical issue index."""
import argparse
import csv
import hashlib
from dataclasses import dataclass, replace
from pathlib import Path


@dataclass(frozen=True)
class Link:
    delay: int = 3200
    jitter: int = 800
    mbps: int = 100
    loss: int = 0
    spikes: str = "-"
    batch: int = 0

    def line(self, at):
        return (f"at={at} delay_us={self.delay} jitter_us={self.jitter} fifo_jitter=1 "
                f"batch_us={self.batch} loss_permille={self.loss} rate_bps={self.mbps * 1000000} "
                f"max_queue_us=200000 up=1 spikes={self.spikes} doze=- busy=-")


LAN = Link()
CROSS = Link(18000, 3000, 25)
WIFI = Link(9000, 1500, 40)
NARROW = replace(WIFI, mbps=6)
STEP = ((0, WIFI), (1500000, NARROW), (3500000, WIFI))
STATIC = ("idle", 96)
OPEN = ("switching", 3)
# v1 cannot shrink or reopen a popup. Alternate document motion and switch only once.
CYCLE = (("dragging", 15), ("scrolling", 15))
BURST = (("idle", 15),) + CYCLE * 2 + (OPEN, ("dragging", 27), STATIC)
SCROLL = (("scrolling", 45),) + (OPEN, ("dragging", 27), ("scrolling", 30), STATIC)
DRAG = (("dragging", 60), OPEN, STATIC)
WORK = (("idle", 15), ("scrolling", 45), ("dragging", 45), OPEN, STATIC)
WAKE = (("idle", 96), OPEN, STATIC)
LIGHT = (("pointer", 60), ("typing", 30), OPEN, STATIC)
START = (("pointer", 90), OPEN, STATIC)


@dataclass(frozen=True)
class Case:
    name: str
    issue: str
    source: str
    phases: tuple = WORK
    network: Link | tuple = LAN
    seed: int = 97
    encode: int = 7000
    decode: int = 0

    def render(self):
        links = ((0, self.network),) if isinstance(self.network, Link) else self.network
        lines = [
            "world 1", f"name hist-{self.name}", "width 1920", "height 1080",
            "fps 30", "codec h264", "byte_model default", f"encode_time openh264-office/{self.encode}",
        ]
        if self.decode:
            lines.append(f"decode_time fixed/{self.decode}")
        lines.extend(["rng_layout 1", f"seed {self.seed}", "estimator frame-v1",
                      "profile stable", "policy office", "start_bps 1000000",
                      "max_bps 30000000", "pacing 0", "fec rs", "start_probe 1",
                      "probe_ids 1", f"phases {len(self.phases)}"])
        lines.extend(f"phase.{i} action={action} frames={n}"
                     for i, (action, n) in enumerate(self.phases))
        lines.append(f"links {len(links)}")
        lines.extend(f"link.{i} {link.line(at)}" for i, (at, link) in enumerate(links))
        return "\n".join(lines) + "\n"


# Keep paired cases on the same RNG seed. Network and compute values are hypotheses.
CASES = (
    Case("wake", "静止三秒后切窗回糊", "W1 O1", WAKE, CROSS),
    Case("wake-spike", "唤醒时往返尖峰", "W1", WAKE, replace(CROSS, spikes="3000000:400000:180000")),
    Case("light", "轻操作后首个大变化", "W1 O1", LIGHT, CROSS),
    Case("start", "首图后持续微动", "O2", START, CROSS),
    Case("start-low", "弱网首屏与三秒后切换", "O2", START, replace(CROSS, mbps=2)),
    Case("lan", "局域网交替拖滚与单次切窗", "M1 M2", BURST),
    Case("cross", "跨网大帧后等待", "M1 M2 X1", BURST, CROSS),
    Case("scroll-lan", "滚动后切窗再拖滚", "M2", SCROLL),
    Case("scroll-cross", "跨网滚动后切窗再拖滚", "M2 X1", SCROLL, CROSS),
    Case("drag", "拖动后切窗对照", "S1", DRAG, WIFI, 2),
    Case("step", "降速时切窗与末幅精修", "S1", DRAG, STEP, 2),
    Case("step-alt", "第二个末幅画质反例", "S1", DRAG, STEP, 7),
    Case("step-control", "第二个反例的恒速对照", "S1", DRAG, WIFI, 7),
    Case("work", "滚动拖动与停手对照", "A X1"),
    Case("encode", "发送端处理过慢", "A W3", encode=45000),
    Case("decode", "接收端处理过慢", "A W2 X1 N1", decode=45000),
    Case("decode-mid", "解码服务接近一帧", "A X1 N1", decode=33000),
    Case("wan", "跨网混合操作对照", "A X1", WORK, CROSS),
    Case("rtt", "高基础往返", "A X1", WORK, replace(CROSS, delay=50000)),
    Case("rate", "低容量下排队与恢复", "A", WORK, replace(CROSS, mbps=8)),
    Case("loss", "独立随机丢包下的恢复", "A N2 R1", WORK, replace(CROSS, loss=10)),
    Case("batch", "成批到达与重传请求", "N2", WORK, replace(CROSS, batch=18000)),
    Case("jitter", "高抖动下停手补清", "J1", WORK, replace(CROSS, jitter=9000)),
    Case("recovery", "降速及回升中保持运动", "A S1", WORK, STEP),
    Case("route", "在途路径条件突变与恢复", "O2", WORK,
         ((0, LAN), (1500000, Link(30000, 5000, 6)), (3500000, LAN))),
    Case("refine", "细化期丢包与确认超时压力", "R1", WAKE, replace(CROSS, loss=30)),
)


def generate(out):
    # A fresh directory prevents stale worlds from silently entering batch.
    worlds = out / "worlds"
    out.mkdir(parents=True, exist_ok=True)
    if any(out.iterdir()):
        raise ValueError("use an empty output directory")
    worlds.mkdir()
    with (out / "manifest.csv").open("x", encoding="utf-8", newline="") as dst:
        w = csv.writer(dst, lineterminator="\n")
        w.writerow(["name", "kind", "issue", "sources", "frames", "fps", "seed", "sha256"])
        for case in CASES:
            name = f"hist-{case.name}"
            body = case.render().encode("ascii")
            with (worlds / (name + ".world")).open("xb") as f:
                f.write(body)
            w.writerow([name, "synthetic", case.issue, case.source,
                        sum(n for _, n in case.phases), 30, case.seed, hashlib.sha256(body).hexdigest()])


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--out", type=Path, required=True)
    args = cli.parse_args()
    try:
        generate(args.out)
    except (OSError, ValueError) as e:
        cli.error(str(e))
    print(f"{len(CASES)} worlds: {args.out / 'worlds'}")
