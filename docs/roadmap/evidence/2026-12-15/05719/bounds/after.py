"""局部等待已经结束后，只交换后续抽签位置。对照每一项退步。"""

import sys
from pathlib import Path

from exchange_draws import draws
from measure import read, require
from score import HERE, equal, line, load, lost

TIME = 18_600_000
KEY = "6aec5ac6c0ff56e9"


def split(folder):
    before = [r for r in draws(folder) if r[0] < TIME]
    after = next(r for r in draws(folder) if r[0] >= TIME)
    require(after[0] == TIME, "切换边界改变")
    return (len(before), sum(r[-1] for r in before), after[3])


def main():
    root = Path(sys.argv[1])
    groups = []
    for name in ("post-cross-old", "post-wake-x"):
        table = load(root / f"{name}.csv")
        equal(load(HERE / f"{name}.csv"), table)
        groups.append(table)
    a_x, b_x = groups
    a, b = [{KEY: table[KEY]} for table in (line, load(root / "wake.csv"))]
    require(lost(a, b) == lost(a, a_x) and len(lost(a, b)) == 7, "交换未带走同组七项")
    focus = {"freezes", "max_wait_ms"}
    for old, new in ((a, b_x), (a_x, b)):
        require(
            not lost(old, new) and {m for _, m in lost(new, old)} == focus,
            "局部干预仍有其他差异",
        )
    old = root / "new-line/s4"
    if not old.is_dir():
        old = root / "line/s4"
    wake = root / "wake-4"
    left = root / "post-cross-old"
    right = root / "post-wake-x"
    require(
        [split(d) for d in (old, left, wake, right)]
        == [(3783, 302, 593), (3783, 302, 329), (3782, 302, 329), (3782, 302, 593)],
        "丢包抽签记录不同",
    )
    for x, y in ((old, right), (left, wake)):
        for r, s in zip(read(x / "frames.csv"), read(y / "frames.csv"), strict=True):
            for key in ("frame_id", "captured_us", "payload_bytes", "luma_psnr_db"):
                require(r[key] == s[key], f"同抽签位置的帧内容不一致 {key}")
    print("第 305 帧操作结束后，七项退步跟随抽签位置，冻结和最长等待跟随首次请求时间")


if __name__ == "__main__":
    main()
