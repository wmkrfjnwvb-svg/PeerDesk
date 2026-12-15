"""只对比首个分歧，避免帧号在后续失配后仍被当作同一输入。"""

import sys
from pathlib import Path

from measure import read, require, save


def encoded(path, frame):
    with (path / "encode.log").open() as f:
        for line in f:
            if line.startswith(f"frame_id={frame} "):
                return dict(pair.split("=", 1) for pair in line.split() if "=" in pair)
    raise ValueError(frame)


def first(left, right):
    for a, b in zip(left, right, strict=False):
        if a != b:
            return a, b
    raise ValueError("没有找到预期分歧")


def compare(paths, labels):
    earlier, later = [read(path / "measures.csv") for path in paths]
    a, b = first(earlier, later)
    changed = {k for k in a if a[k] != b[k]}
    require(
        a["id"] == "68" and changed == {"capacity_after_bps", "rate_after_bps"},
        f"首次调速变化 {changed}",
    )
    (start,) = [r for r in earlier if r["id"] == "14" and r["probe"] == "false"]
    require(
        int(start["capacity_before_bps"]) * 1500 // 1000
        == int(b["capacity_after_bps"]),
        "连续试发基数不同",
    )
    frames = first(*(read(p / "frames.csv") for p in paths))
    for name, path, r, f in zip(labels, paths, (a, b), frames, strict=True):
        m = encoded(path, 71)
        require(
            f["frame_id"] == "71"
            and f["captured_us"] == "5399946"
            and m["source"] == "previous",
            "首次编码变化",
        )
        require(
            f["link_bps"] == r["rate_after_bps"]
            and int(r["at_us"]) < int(f["captured_us"]),
            "反馈没有进入下一帧",
        )
        yield {
            "arm": name,
            "sample_us": r["at_us"],
            "input_bps": r["sample_bps"],
            "after_bps": r["capacity_after_bps"],
            "target_bps": f["link_bps"],
            "frame_budget": f["encoder_budget_bytes"],
            "qp_budget": m["target"],
            "chosen_qp": m["selected"],
            "payload": f["payload_bytes"],
            "luma_db": f["luma_psnr_db"],
        }


if __name__ == "__main__":
    line, plain, current, recheck, out = map(Path, sys.argv[1:])
    rows = list(compare((line, plain), ("band", "band-recheck")))
    rows.extend(compare((current, recheck), ("exchange", "exchange-recheck")))
    require(
        all(
            {k: v for k, v in x.items() if k != "arm"}
            == {k: v for k, v in y.items() if k != "arm"}
            for x, y in zip(rows[:2], rows[2:], strict=True)
        ),
        "两路首个变化不同",
    )
    save(out, rows)
