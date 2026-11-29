#!/usr/bin/env python3
"""UCC 4G LTE 数据集（Raca 等，MMSys 2018，Zenodo 10.5281/zenodo.1219679，CC BY 4.0）→ 仓库里的吞吐轨迹子集。

用法：scripts/ucc4g-traces.py <解压后的 Dataset 目录> <输出目录>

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
"""

import csv
import os
import sys
from datetime import datetime

MOBILITY = ["static", "pedestrian", "car", "bus", "train"]
KEEP_S = 600


def rows(path):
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
    for s in range(0, min(end + 1, KEEP_S)):
        key = start.fromtimestamp(start.timestamp() + s)
        got = out.get(key)
        last = got if got is not None else last
        series.append((s, *last))
    return series


def main():
    src, dst = sys.argv[1], sys.argv[2]
    os.makedirs(dst, exist_ok=True)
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
            with open(out, "w") as f:
                f.write(
                    f"# UCC 4G LTE（Raca 等，MMSys 2018，doi:10.5281/zenodo.1219679，CC BY 4.0），{m} 的第 {i} 条，"
                    f"前 {len(series)} 秒\n"
                    "# 已修改：只留每秒的下行、上行吞吐（kbit/s），去掉位置、小区、运营商、速度和信号各列，去重复秒；软件没在下载（State=I）的秒沿用上一秒；"
                    "转换：scripts/ucc4g-traces.py\n"
                    "# 秒,下行kbps,上行kbps\n"
                )
                for s, dl, ul in series:
                    f.write(f"{s},{dl},{ul}\n")
            print(out, len(series))


if __name__ == "__main__":
    main()
