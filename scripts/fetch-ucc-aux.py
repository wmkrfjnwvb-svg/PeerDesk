#!/usr/bin/env python3
"""下载 UCC 4G 的 Auxiliary_Traces.zip（只在本地用，原始数据不进仓库；a3-plan 第 23 节）。

用法：scripts/fetch-ucc-aux.py <输出目录>

- 来源：http(s)://cs1dev.ucc.ie/misl/4G_Dataset/Auxiliary_Traces.zip（Raca 等，MMSys 2018 数据集的附带轨迹，55 条，
  格式同 LTE_Dataset：Default/{tram,car,train}、Moto/{car,static,pedestrian}）。
- **许可不清楚**：不在 Zenodo 1219679 里，UCC 的页面只要求引用论文。所以只在本地核对统计、推参数，统计可以进仓库，
  原始轨迹不进仓库、不进总体、不进指纹。要用原始轨迹，先写信问 UCC 确认许可。
- 校验：904066 字节，md5 c3395701615d9167d8a3d5290210e5c7（2026-11-29 下载后自己算的）。对不上就删掉、报错。
- 网络不稳时重试（退避 2、4、8、16 秒）。
"""

import hashlib
import os
import sys
import time
import urllib.request

URL = "https://cs1dev.ucc.ie/misl/4G_Dataset/Auxiliary_Traces.zip"
SIZE = 904066
MD5 = "c3395701615d9167d8a3d5290210e5c7"


def main():
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    dst = sys.argv[1]
    repo = os.path.realpath(os.path.join(os.path.dirname(__file__), ".."))
    if os.path.realpath(dst).startswith(repo + os.sep):
        sys.exit("输出目录不能在仓库里：这份数据的许可不清楚，不进仓库")
    os.makedirs(dst, exist_ok=True)
    out = os.path.join(dst, "Auxiliary_Traces.zip")
    for attempt in range(5):
        try:
            with urllib.request.urlopen(URL, timeout=60) as r:
                data = r.read()
            break
        except OSError as e:
            if attempt == 4:
                sys.exit(f"下载失败：{e}")
            time.sleep(2 ** (attempt + 1))
    md5 = hashlib.md5(data).hexdigest()
    if len(data) != SIZE or md5 != MD5:
        sys.exit(f"校验不对：{len(data)} 字节、md5 {md5}（应当 {SIZE} 字节、{MD5}），没有保存")
    with open(out, "wb") as f:
        f.write(data)
    print(out, len(data), md5)


if __name__ == "__main__":
    main()
