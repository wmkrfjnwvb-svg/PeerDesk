"""同源实显误差沿连续增量方向的理论上限。不得用于在线控制。"""
import argparse
import csv
import gzip
import math
from pathlib import Path
import sys


def project(row):
    count = int(row["pixels"])
    error = float(row["error_sq"])
    change = float(row["change_sq"])
    dot = float(row["error_dot_change"])
    large, small = float(row["gain_sq_16"]), float(row["gain_sq_4"])
    if count <= 0 or min(error, change, large, small) < 0 or not all(
        map(math.isfinite, (error, change, dot, large, small))
    ):
        raise ValueError("非法投影记录")
    if not change and (dot or large or small):
        raise ValueError("无亮度变化却有可消除误差")
    gain = dot * dot / change if change else 0.0
    # 更细的自由分块必能复现粗分块解。仅给浮点累加和的舍入留余量。
    for left, right in ((gain, large), (large, small), (small, error)):
        if left > right and not math.isclose(left, right, rel_tol=1e-8, abs_tol=1e-8):
            raise ValueError("分块收益不满足上界顺序")
    reductions = dict(before=0, whole=gain, block16=large, block4=small)
    return {k: score((error - v) / count) for k, v in reductions.items()}


def score(mse):
    return 99.0 if mse <= 1e-9 else 10 * math.log10(255**2 / mse)


def read(folder, name):
    path = folder / (name + ".csv")
    if not path.is_file():
        path = path.with_suffix(".csv.gz")
    reader = gzip.open if path.suffix == ".gz" else open
    with reader(path, "rt", encoding="utf-8", newline="") as stream:
        return list(csv.DictReader(stream))


def indexed(folder, name):
    rows = read(folder, name)
    table = {int(r["frame_id"]): r for r in rows}
    if len(table) != len(rows):
        raise ValueError(f"{folder} 帧号重复")
    return table


def checked(folder):
    frames = indexed(folder, "frames")
    for frame, values in indexed(folder, "residual").items():
        previous, current = frames[frame - 1], frames[frame]
        at = int(current["shown_us"])
        if int(previous["shown_us"]) > at:
            raise ValueError("实显时间倒退")
        result = project(values)
        if not math.isclose(result["before"], float(current["luma_psnr_db"]),
                            rel_tol=0, abs_tol=1e-7):
            raise ValueError("离线误差与原逐帧评分不符")
        yield {"world": folder.name, "frame": frame, "key": current["key"],
               "shown_us": at, **result}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("trace", nargs="+", type=Path)
    args = parser.parse_args()
    rows = [r for path in args.trace for r in checked(path)]
    if not rows:
        parser.error("没有可配对样本")
    out = csv.DictWriter(sys.stdout, fieldnames=rows[0], lineterminator="\n")
    out.writeheader()
    out.writerows(rows)
