#!/usr/bin/env python3
"""UCC 4G LTE 数据集（Raca 等，MMSys 2018，Zenodo 10.5281/zenodo.1219679，CC BY 4.0）→ 仓库里的吞吐轨迹子集。

用法：scripts/ucc4g-traces.py <解压后的 Dataset 目录> <输出目录> [--all]
（--all：除默认那 26 条外，把其余的全部整段转出来，不截 600 秒，文件名是场景加测量开始时刻，
例如 ucc4g-car-20171204-092233.csv。默认 26 条的名字和内容不变。）

做了什么（改动写进每个文件的头注释，CC BY 4.0 要求注明修改）：
- 每种移动场景（static、pedestrian、car、bus、train）取两条：先按行数从长到短排，每家运营商（文件名的 A、B）最多取一条，
  不够两条时再取同一家的下一条；
- 每条只留前 600 秒；
- 只留三列：第几秒（从 0 起）、下行、上行（原文的 DL_bitrate、UL_bitrate，单位按数据集的最大值 173016 对上原文的“0–173 Mbit/s”，
  是 kbit/s）；
- **去掉**经纬度、服务小区的经纬度和距离、小区号、运营商、速度（能定位到人或地点的字段），以及信号质量各列（这里用不到）；
- 同一秒重复的行（轨迹开头常见）只留第一行；缺的秒沿用上一秒；
- `State` 列是 `I` 的秒当缺值，沿用上一个下载中（`D`）的秒的值。依据：数据集的采集说明
  （http://cs1dev.ucc.ie/misl/4G_Dataset/instructions_collecting_gnet.pdf）让测量软件循环“下载、停 5 秒”
  （“Set download time to 1000 seconds and 5 seconds for pause interval”），`I` 是两次下载之间软件没在下载，吞吐为 0 不代表没信号
  （全部 135 条里 `I` 的 14187 秒下行都是 0）；`D` 的秒吞吐为 0（4143 秒）是在下载却没有数据，当真的卡住或没信号，保留。
- 波动大的加选（2026-11-29，主会话要求；a3-plan 第 22 节）：火车、开车各再加 6 条，公交再加 4 条，按数据挑，不手挑：
  - 窗口同上（每条前 600 秒），只看 `D` 的秒；`D` 的秒不到 300 的不选（太短，放不满一次会话）；
  - 三个量：下行吞吐的变异系数（标准差 ÷ 均值）、断网秒数（`D` 且下行为 0）、切换次数（相邻两个 `D` 的秒 CellID 不同；
    CellID 只在这里用，不写进输出）；
  - 同一类里每个量从大到小排名（并列取平均名次），三个名次相加，和最小的先选；和相同按文件名；已经选了的两条不再选；
  - 选上的写成 ucc4g-<类>-3、-4……，头注释写原文件名里的日期时间（文件名是运营商字母加测量开始时刻，不含位置）
    之外的三个量；运营商字母不写。
"""

import csv
import os
import sys
from datetime import datetime

MOBILITY = ["static", "pedestrian", "car", "bus", "train"]
KEEP_S = 600
EXTRA = {"train": 6, "car": 6, "bus": 4}
MIN_D_S = 300


def volatility(path):
    """前 KEEP_S 秒里（变异系数，断网秒数，切换次数，D 的秒数）。"""
    seen = {}
    with open(path, newline="") as f:
        for r in csv.DictReader(f):
            seen.setdefault(datetime.strptime(r["Timestamp"], "%Y.%m.%d_%H.%M.%S"), r)
    ts = sorted(seen)
    d = [seen[t] for t in ts if (t - ts[0]).total_seconds() < KEEP_S and seen[t]["State"] != "I"]
    dl = [int(r["DL_bitrate"] or 0) for r in d]
    mean = sum(dl) / len(dl) if dl else 0
    cv = (sum((x - mean) ** 2 for x in dl) / len(dl)) ** 0.5 / mean if mean > 0 else 0
    outage = sum(1 for x in dl if x == 0)
    handovers = sum(1 for a, b in zip(d, d[1:]) if a["CellID"] != b["CellID"])
    return cv, outage, handovers, len(d)


def ranks(values):
    """从大到小的名次（1 起，并列取平均）。"""
    order = sorted(range(len(values)), key=lambda i: -values[i])
    out = [0.0] * len(values)
    i = 0
    while i < len(order):
        j = i
        while j + 1 < len(order) and values[order[j + 1]] == values[order[i]]:
            j += 1
        for k in range(i, j + 1):
            out[order[k]] = (i + j) / 2 + 1
        i = j + 1
    return out


def pick_volatile(src, m, taken):
    names = sorted(n for n in os.listdir(os.path.join(src, m)) if n not in taken)
    stats = {n: volatility(os.path.join(src, m, n)) for n in names}
    names = [n for n in names if stats[n][3] >= MIN_D_S]
    cols = [ranks([stats[n][k] for n in names]) for k in range(3)]
    score = {n: sum(c[i] for c in cols) for i, n in enumerate(names)}
    return [(n, stats[n]) for n in sorted(names, key=lambda n: (score[n], n))[: EXTRA.get(m, 0)]]


def write(out, m, i, series, note, title=None):
    with open(out, "w") as f:
        f.write(
            f"# UCC 4G LTE（Raca 等，MMSys 2018，doi:10.5281/zenodo.1219679，CC BY 4.0），"
            + (title or f"{m} 的第 {i} 条，前 {len(series)} 秒") + f"{note}\n"
            "# 已修改：只留每秒的下行、上行吞吐（kbit/s），去掉位置、小区、运营商、速度和信号各列，去重复秒；软件没在下载（State=I）的秒沿用上一秒；"
            "转换：scripts/ucc4g-traces.py\n"
            "# 秒,下行kbps,上行kbps\n"
        )
        for s, dl, ul in series:
            f.write(f"{s},{dl},{ul}\n")


def rows(path, keep=KEEP_S):
    out = {}
    with open(path, newline="") as f:
        for r in csv.DictReader(f):
            t = datetime.strptime(r["Timestamp"], "%Y.%m.%d_%H.%M.%S")
            if r["State"] == "I":
                # 软件没在下载：这一秒没有测量，留给后面沿用上一秒
                out.setdefault(t, None)
            else:
                out.setdefault(t, (int(r["DL_bitrate"] or 0), int(r["UL_bitrate"] or 0)))
    if not out:
        return []
    start = min(out)
    series, last = [], (0, 0)
    end = int((max(out) - start).total_seconds())
    for s in range(0, end + 1 if keep is None else min(end + 1, keep)):
        key = start.fromtimestamp(start.timestamp() + s)
        got = out.get(key)
        last = got if got is not None else last
        series.append((s, *last))
    return series


def main():
    everything = "--all" in sys.argv[3:]
    src, dst = sys.argv[1], sys.argv[2]
    os.makedirs(dst, exist_ok=True)
    done = set()
    for m in MOBILITY:
        files = sorted(
            os.listdir(os.path.join(src, m)),
            key=lambda n: -sum(1 for _ in open(os.path.join(src, m, n))),
        )
        picked, ops = [], set()
        for n in files:
            if n[0] not in ops:
                picked.append(n)
                ops.add(n[0])
            if len(picked) == 2:
                break
        for n in files:
            if len(picked) == 2:
                break
            if n not in picked:
                picked.append(n)
        for i, n in enumerate(picked, 1):
            series = rows(os.path.join(src, m, n))
            out = os.path.join(dst, f"ucc4g-{m}-{i}.csv")
            write(out, m, i, series, "")
            print(out, len(series))
        volatile = pick_volatile(src, m, set(picked))
        for i, (n, (cv, outage, ho, d)) in enumerate(volatile, len(picked) + 1):
            series = rows(os.path.join(src, m, n))
            out = os.path.join(dst, f"ucc4g-{m}-{i}.csv")
            note = f"；波动大的加选：测量开始 {n[2:-4]}，变异系数 {cv:.2f}、断网 {outage} 秒、切换 {ho} 次（{d} 个下载中的秒）"
            write(out, m, i, series, note)
            print(out, len(series), f"{cv:.2f}", outage, ho, d)
        if not everything:
            continue
        used = set(picked) | {n for n, _ in volatile}
        for n in sorted(set(files) - used):
            series = rows(os.path.join(src, m, n), None)
            if not series:
                print("空文件，跳过", m, n)
                continue
            when = datetime.strptime(n[:-4].split("_", 1)[1], "%Y.%m.%d_%H.%M.%S")
            out = os.path.join(dst, f"ucc4g-{m}-{when:%Y%m%d-%H%M%S}.csv")
            if os.path.exists(out) and out in done:
                out = out[:-4] + "-b.csv"
            done.add(out)
            write(out, m, 0, series, "", f"{m}，测量开始 {when:%Y.%m.%d_%H.%M.%S}，整段 {len(series)} 秒")
            print(out, len(series))


if __name__ == "__main__":
    main()
