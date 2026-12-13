"""只改变合成输入的 start_probe，按共同采集内容核对后续代价。"""
from bisect import bisect_right
from pathlib import Path
import runpy
import sys
from types import SimpleNamespace

supply = SimpleNamespace(**runpy.run_path("scripts/motion_supply.py"))


def observe(path):
    key, totals, displays = supply.summary(path)
    folder = path.with_suffix("")
    frames, sequence = supply.read_frames(folder, totals)
    shown = {at: row for at, row in frames.items() if row["shown_us"] != "NA"}
    content = [(row["captured_us"], row["video_frame"]) for row in supply.read(folder / "captures.csv")]
    # 固定同一台 360 Hz 面板，按刷新时刻直接找已交付的最后一幅。
    times = [at for at, _ in sequence]
    zero = next(int(r["sampled"]) for r in displays if r["hz"] == "360")
    counts = []
    for phase in (0, 500_000):
        moments = range(phase, totals["duration_us"] * 360, 1_000_000)
        indices = {bisect_right(times, n // 360) for n in moments}
        counts.append(len(indices - {0}))
    supply.require(counts[0] == zero, "零相位未复现")
    return key.pop("template_hash"), (key, content), shown, counts


def compare(before, after):
    on, source, a, x = observe(before)
    off, other, b, y = observe(after)
    supply.require(on != off and source == other, "模板未变或源时钟和内容不一致")
    both = sorted(a.keys() & b.keys())
    supply.require(both, "没有相同内容的交付")
    delay = [int(b[t]["shown_us"]) - int(a[t]["shown_us"]) for t in both]
    quality = {t: float(b[t]["luma_psnr_db"]) - float(a[t]["luma_psnr_db"]) for t in both}
    return dict(on=on, off=off, only_on=len(a) - len(both), only_off=len(b) - len(both),
                both=len(both), earlier=sum(v < 0 for v in delay), later=sum(v > 0 for v in delay),
                lower=sum(v < 0 for v in quality.values()), higher=sum(v > 0 for v in quality.values()),
                first_lower_capture_us=next((t for t, v in quality.items() if v < 0), "NA"),
                worst_delay_delta_us=max(delay), worst_psnr_delta_db=min(quality.values()),
                zero_on=x[0], zero_off=y[0], half_on=x[1], half_off=y[1])


if __name__ == "__main__":
    root = Path(sys.argv[1])
    rows = []
    for link in (1, 300):
        for cap in (1, 30):
            on = root / f"src360-enc0-link{link}-max{cap}-t360.csv"
            off, = root.glob(f"plain-*-{link}m-*-360fps-*-enc0-max{cap}000000-4s.world.csv")
            rows.append(dict(link_mbps=link, max_mbps=cap, **compare(on, off)))
    supply.write(Path(sys.argv[2]), rows)
