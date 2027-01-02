#!/usr/bin/env python3
"""数据来源登记（crates/e2e/traces/SOURCES.csv）的检查，只用标准库：python3 -I scripts/test_sources.py

- 三个数据目录（crates/e2e/traces、crates/e2e/bench、docs/research/data）里的每个文件都要对得上某一行的 repo_paths；
- 第三方数据的行不能缺许可、许可原文、官网、下载地址、证据、署名；
- 进了仓库的第三方数据不能是 unverified 或不允许商用；相同方式共享的只能放在 by-sa 目录里。
"""

import csv
import fnmatch
import os
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
REGISTER = ROOT / "crates/e2e/traces/SOURCES.csv"
DATA_DIRS = ("crates/e2e/traces", "crates/e2e/bench", "docs/research/data")
REQUIRED = ("name", "official_page", "download", "licence", "licence_quote", "licence_where", "evidence", "status")


def rows():
    with REGISTER.open(encoding="utf-8", newline="") as f:
        return list(csv.DictReader(f))


def patterns(row):
    return [p for p in row["repo_paths"].split(";") if p]


def files():
    for top in DATA_DIRS:
        for folder, dirs, names in os.walk(ROOT / top):
            dirs[:] = [d for d in dirs if d != "__pycache__"]
            for name in names:
                yield (Path(folder) / name).relative_to(ROOT).as_posix()


def matches(path, pattern):
    # docs/research/data/*.md 这类只匹配本层；以 /* 结尾的匹配整棵子树
    if pattern.endswith("/*"):
        return path.startswith(pattern[:-1])
    return path.count("/") == pattern.count("/") and fnmatch.fnmatchcase(path, pattern)


class Sources(unittest.TestCase):
    def test_ids_are_unique(self):
        ids = [r["id"] for r in rows()]
        self.assertEqual(len(ids), len(set(ids)))

    def test_every_data_file_has_a_row(self):
        known = [p for r in rows() for p in patterns(r)]
        missing = [f for f in files() if not any(matches(f, p) for p in known)]
        self.assertEqual(missing, [], "这些文件没有登记来源")

    def test_every_listed_path_exists(self):
        present = list(files())
        # 划分清单和留出集在分支 data/real-traces 上，合并前可以不存在
        later = {"crates/e2e/traces/SPLIT.csv"}
        for r in rows():
            for p in patterns(r):
                if p not in later:
                    self.assertTrue(any(matches(f, p) for f in present), f"{r['id']}: {p} 对不上任何文件")

    def test_third_party_rows_are_complete(self):
        for r in rows():
            if r["kind"] == "own":
                continue
            for column in REQUIRED:
                self.assertTrue(r[column].strip(), f"{r['id']} 缺 {column}")
            if r["kind"] == "third-party":
                for column in ("attribution", "commercial", "share_alike", "taken", "modifications"):
                    self.assertTrue(r[column].strip(), f"{r['id']} 缺 {column}")

    def test_data_in_the_repo_is_allowed(self):
        for r in rows():
            if r["kind"] != "third-party" or not patterns(r):
                continue
            self.assertEqual(r["commercial"], "yes", r["id"])
            for column in ("licence", "licence_quote", "evidence"):
                self.assertNotIn("unverified", r[column], r["id"])
            if r["share_alike"] == "yes":
                for p in patterns(r):
                    self.assertIn("/by-sa/", p, f"{r['id']}: 相同方式共享的数据要单独存放")

    def test_new_third_party_directory_is_caught(self):
        known = [p for r in rows() for p in patterns(r)]
        for path in ("crates/e2e/traces/newset/a.csv", "docs/research/data/newset/a.csv"):
            self.assertFalse(any(matches(path, p) for p in known), path)


if __name__ == "__main__":
    unittest.main()
