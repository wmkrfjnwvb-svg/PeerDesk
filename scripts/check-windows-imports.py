#!/usr/bin/env python3
"""核对 Windows 程序的导入表：依赖 VC++ 运行库（用户电脑上不一定有）就失败。

用法：check-windows-imports.py peerdesk.exe [更多 exe 或 dll]
      check-windows-imports.py --self-test
只用标准库解析 PE，不依赖 dumpbin，在 Linux 上也能跑。普通导入和延迟导入都看。
"""
import re
import struct
import sys

# VC++ Redistributable 里的库。Windows 自带的（kernel32、ucrtbase、api-ms-win-*）不在内。
REDIST = re.compile(r"^(vcruntime|msvcp|msvcr|concrt|vccorlib|vcomp|mfc)\d+.*\.dll$", re.I)


def imports(data):
    """PE 文件导入的 DLL 名字。不是 PE、表损坏时抛 ValueError。"""
    try:
        return _imports(data)
    except (struct.error, IndexError) as e:
        raise ValueError(f"PE 结构不完整：{e}") from e


def _imports(data):
    u16 = lambda at: struct.unpack_from("<H", data, at)[0]
    u32 = lambda at: struct.unpack_from("<I", data, at)[0]
    if data[:2] != b"MZ":
        raise ValueError("不是 PE 文件")
    pe = u32(0x3C)
    if data[pe : pe + 4] != b"PE\0\0":
        raise ValueError("不是 PE 文件")
    optional = pe + 24
    magic = u16(optional)
    if magic not in (0x10B, 0x20B):
        raise ValueError(f"不认识的 PE 格式 {magic:#x}")
    directories = optional + (112 if magic == 0x20B else 96)
    table = optional + u16(pe + 20)
    sections = []
    for i in range(u16(pe + 6)):
        at = table + 40 * i
        size, rva, raw_size, raw = struct.unpack_from("<4I", data, at + 8)
        sections.append((rva, max(size, raw_size), raw))

    def offset(rva):
        for start, size, raw in sections:
            if start <= rva < start + size:
                return rva - start + raw
        raise ValueError(f"地址 {rva:#x} 不在任何段里")

    names = []
    # (目录编号, 每项大小, 名字字段的位置)：1 是导入表，13 是延迟导入表
    for index, step, field in ((1, 20, 12), (13, 32, 4)):
        if index >= u32(directories - 4):
            continue
        rva = u32(directories + 8 * index)
        if rva == 0:
            continue
        at = offset(rva)
        while u32(at + field) != 0:
            start = offset(u32(at + field))
            names.append(data[start : data.index(b"\0", start)].decode("ascii"))
            at += step
    return names


def sample(name, delayed=False):
    """最小的 64 位 PE：只有一个段，导入一个 DLL（自测用）。"""
    data = bytearray(0x400)
    data[:2] = b"MZ"
    struct.pack_into("<I", data, 0x3C, 0x40)
    data[0x40:0x44] = b"PE\0\0"
    struct.pack_into("<H", data, 0x46, 1)
    struct.pack_into("<H", data, 0x54, 240)
    struct.pack_into("<H", data, 0x58, 0x20B)
    struct.pack_into("<I", data, 0x58 + 108, 16)
    struct.pack_into("<I", data, 0x58 + 112 + 8 * (13 if delayed else 1), 0x1000)
    struct.pack_into("<4I", data, 0x58 + 240 + 8, 0x200, 0x1000, 0x200, 0x200)
    struct.pack_into("<I", data, 0x200 + (4 if delayed else 12), 0x1100)
    data[0x300 : 0x300 + len(name)] = name.encode()
    return bytes(data)


def self_test():
    for delayed in (False, True):
        for name, bad in (
            ("VCRUNTIME140.dll", True),
            ("vcruntime140_1.dll", True),
            ("MSVCP140.dll", True),
            ("KERNEL32.dll", False),
            ("api-ms-win-crt-runtime-l1-1-0.dll", False),
        ):
            assert imports(sample(name, delayed)) == [name]
            assert bool(REDIST.match(name)) == bad, name
    for broken in (b"", b"ELF", sample("a.dll")[:0x210]):
        try:
            imports(broken)
        except ValueError:
            continue
        raise AssertionError("损坏的文件应当报错")
    print("自测通过")


def main(paths):
    if paths == ["--self-test"]:
        self_test()
        return 0
    if not paths:
        print(__doc__, file=sys.stderr)
        return 2
    failed = False
    for path in paths:
        with open(path, "rb") as f:
            names = imports(f.read())
        # 一个导入都没有说明解析错了，不能当作通过
        if not names:
            raise ValueError(f"{path}：没有读到导入表")
        bad = sorted({n for n in names if REDIST.match(n)})
        print(f"{path}：导入 {len(names)} 个 DLL：{', '.join(names)}")
        if bad:
            failed = True
            print(
                f"错误：{path} 依赖 VC++ 运行库 {', '.join(bad)}，没装它的电脑上打不开。"
                "检查 .cargo/config.toml 的 crt-static 和是否设了 RUSTFLAGS。",
                file=sys.stderr,
            )
    return 1 if failed else 0


if __name__ == "__main__":
    sys.stdout.reconfigure(encoding="utf-8")
    sys.stderr.reconfigure(encoding="utf-8")
    sys.exit(main(sys.argv[1:]))
