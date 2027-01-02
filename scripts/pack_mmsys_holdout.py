#!/usr/bin/env python3
"""把 MMSys 2024 仿真集的 1,982 通留出通话打成和开发包同一格式的压缩包（只当验证集，见 crates/e2e/traces/SPLIT.md）。

用法：
  python3 -I scripts/pack_mmsys.py <放三个原始 ZIP 的目录>          # 先导出 mmsys-export/mmsys-part-001.zip
  python3 -I scripts/pack_mmsys_holdout.py <.../mmsys-part-001.zip> --out <新目录> [--check-dev]

分区、取整和选窗全部用 mmsys_catalog.py 原样的函数，这里只是把整个 holdout 分区写出去。
--check-dev 另外重建开发包，和仓库里的两个 csv.gz 解压后逐字节比较：一致说明分区和提交时的一样。
只打印条数和校验结果，**不打印也不计算留出集的任何统计量**。需要 NumPy。
"""
import argparse
import gzip
import hashlib
from pathlib import Path
import shutil
import sys
import tempfile

sys.path.insert(0, str(Path(__file__).resolve().parent))
import mmsys_catalog as catalog  # noqa: E402

HOLDOUT, DEV = 1982, 6716


def pack(folder, calls):
    """与 mmsys_catalog.write_dev 相同的写法，只是换了分区。"""
    folder.mkdir(parents=True)
    with tempfile.TemporaryDirectory() as tmp:
        plain = Path(tmp) / "plain"
        catalog.write(plain, calls)
        for name in ("cases.csv", "links.csv"):
            with (plain / name).open("rb") as src, (folder / (name + ".gz")).open("xb") as dst:
                with gzip.GzipFile(filename="", mode="wb", fileobj=dst, mtime=0) as packed:
                    shutil.copyfileobj(src, packed)


def unpacked_sha(path):
    return hashlib.sha256(gzip.open(path, "rb").read()).hexdigest()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("archive", type=Path)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--check-dev", action="store_true")
    args = parser.parse_args()
    calls = catalog.load(args.archive)  # 核对整套 9,405 通的联合摘要
    catalog.partition(calls, catalog.legacy_shapes(calls, catalog.TRACES / "ms-full"))
    holdout = [c for c in calls if c.split == "holdout"]
    dev = [c for c in calls if c.split == "dev"]
    legacy = len(calls) - len(holdout) - len(dev)
    if (len(holdout), len(dev)) != (HOLDOUT, DEV):
        sys.exit(f"分区数量不符：holdout {len(holdout)}，dev {len(dev)}")
    if {c.shape for c in holdout} & {c.shape for c in dev}:
        sys.exit("holdout 和 dev 有相同的整段序列")
    if args.check_dev:
        committed = catalog.TRACES / "mmsys24/dev"
        with tempfile.TemporaryDirectory() as tmp:
            again = Path(tmp) / "dev"
            pack(again, dev)
            for name in ("cases.csv.gz", "links.csv.gz"):
                if unpacked_sha(again / name) != unpacked_sha(committed / name):
                    sys.exit(f"重建的开发包和仓库里的不同：{name}")
        print("开发包重建一致（cases、links 解压后逐字节相同）")
    pack(args.out, holdout)
    for name in ("cases.csv.gz", "links.csv.gz"):
        print(f"{name} 解压后 sha256 {unpacked_sha(args.out / name)}")
    print(f"通话 {len(calls)}：dev {len(dev)}，holdout {len(holdout)}，legacy {legacy}")


if __name__ == "__main__":
    main()
