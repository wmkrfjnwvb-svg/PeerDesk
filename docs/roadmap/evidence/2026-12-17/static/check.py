"""复核实际 H.264 像素、动作流量与中断。时长另列，不能替代端到端实测。"""
import csv
import statistics
from pathlib import Path

HERE = Path(__file__).resolve().parent


def require(ok, detail):
    if not ok:
        raise ValueError(detail)


def split(path, title):
    return [row.split()[1:] for row in path.read_text().splitlines() if row.startswith(title + " ")]


def still(path, seed):
    [record] = split(path, "summary")
    n, frames, idrs, size, end, _, edge, reference, psnr = record
    rows = split(path, "still")
    require(int(n) == seed and len(rows) == int(frames), path)
    require(all(int(row[0]) == seed and int(row[2]) == i for i, row in enumerate(rows, 1)), path)
    require(sum(int(row[3]) for row in rows) == int(size), path)
    require(rows[0][4] == "26" and rows[-1][1] == end, path)
    peak = max(int(row[3]) for row in rows[1:])
    return [int(frames), int(idrs), int(size), int(end), peak, float(edge), float(reference), float(psnr)]


def actions(path):
    rows = split(path, "motion")
    require([int(r[1]) for r in rows] == list(range(600, 690)), path)
    require([r[2] for r in rows] == [act for act in ("Pointer", "Scrolling", "Video") for _ in range(30)], path)
    return rows


def compare(pair, seed):
    old, new = [still(file, seed) for file in pair]
    print(f"桌面 {seed}    帧数、IDR、字节、末拍、增量峰值、边缘 MSE、参考 MSE、亮度 PSNR")
    print("  改前", old)
    print("  候选", new)
    require(all(x <= y for x, y in zip(new[:6], old[:6])), f"桌面 {seed} 静态开销")
    require(new[6] == old[6] and new[7] >= old[7], f"桌面 {seed} 参考或亮度变化")
    require(new[5] <= 2 * new[6] and new[4] <= 20_000_000 // 8 // 60, f"桌面 {seed} 像素或峰值")
    a, b = map(actions, pair)
    for name in ("Pointer", "Scrolling", "Video"):
        segments = [[row for row in arm if row[2] == name] for arm in (a, b)]
        key, sizes, psnrs = [[[convert(row[k]) for row in seg] for seg in segments]
                             for k, convert in ((3, int), (4, int), (7, float))]
        more = [y - x for x, y in zip(*sizes) if y > x]
        diff = min(y - x for x, y in zip(*psnrs))
        print(f"  {name} 总字节 {list(map(sum, sizes))} 峰值 {list(map(max, sizes))} "
              f"最低逐帧亮度差 {diff:+.4f} dB，{len(more)} 帧增大，最多 {max(more, default=0)} B")
        require(sum(key[1]) <= sum(key[0]), name)
        require(sum(sizes[1]) <= sum(sizes[0]) and max(sizes[1]) <= max(sizes[0]), name)
        require(diff >= 0, name)


def profile(path):
    frames = [r[:5] for r in split(path, "still")]
    moving = [r[:6] + r[7:] for r in split(path, "motion")]
    [result] = split(path, "summary")
    return frames, moving, result[:5] + result[6:]


def fallback():
    normal = profile(HERE / "base-1.log")
    for name in ("single-1.log", "limited-1.log"):
        require(profile(HERE / name) == normal, f"{name} 未复现原版帧序列")
    print("单执行单元及显式突发上限均复现原版 105 幅的长度、片 QP 和恢复亮度")


def interrupt():
    samples = split(HERE / "resume.log", "resume")
    require([(int(r[0]), r[1]) for r in samples] ==
            [(cut, arm) for cut in range(11, 27) for arm in ("true", "false")], "打断点不完整")
    improved = 0
    for old, new in zip(samples[::2], samples[1::2]):
        # 帧数、总量、移动帧、串行时长、边缘误差、负亮度。允许原地持平。
        delta = [float(new[i]) - float(old[i]) for i in (2, 3, 5, 6, 8)]
        delta.append(float(old[9]) - float(new[9]))
        require(max(delta) <= 0, (old[0], delta))
        improved += int(min(delta) < 0)
    print(f"16 个打断时点中 {improved} 个改善，{16 - improved} 个持平")


def timings(path):
    with path.open() as source:
        data = list(csv.DictReader(source))
    require(len(data) > 0 and len(data) % 2 == 0, path)
    count = len(data) // 2
    print(path.name, count, "对实耗，中位数单位 µs")
    keys = list(data[0])[2:]
    for arm in ("base", "trial"):
        rows = sorted((r for r in data if r["arm"] == arm), key=lambda r: int(r["pair"]))
        require([int(r["pair"]) for r in rows] == list(range(count)), path)
        print(" ", arm, {k: statistics.median(int(r[k]) for r in rows) for k in keys})
        print("  P95", {k: sorted(int(r[k]) for r in rows)[(95 * count - 1) // 100] for k in keys})


def main():
    for seed in (1, 2, 3):
        compare([HERE / f"{arm}-{seed}.log" for arm in ("base", "trial")], seed)
    interrupt()
    fallback()
    for path in sorted(HERE.glob("time-*.csv")):
        timings(path)


if __name__ == "__main__":
    main()
