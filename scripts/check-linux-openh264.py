"""核对本次 Linux x64 客户端构建实际使用的 OpenH264 静态库，包括缓存命中。"""
import json
from pathlib import Path
import subprocess
import sys


# openh264-sys2 0.9.10 按库单独调用 NASM。缺少汇编器或某组失败时仍能构建成功。
ASSEMBLY = {
    "common": "mc_luma.o",
    "encoder": "quant.o",
    "decoder": "intra_pred.o",
    "processing": "downsample_bilinear.o",
}


def check(directory):
    for group, member in ASSEMBLY.items():
        archive = directory / f"libopenh264_{group}.a"
        objects = subprocess.check_output(["ar", "t", archive], text=True).splitlines()
        if member not in objects:
            raise SystemExit(f"{archive.name} 缺少 {member}，检查 NASM、OPENH264_NO_ASM 和构建缓存")
    print("已核实 Linux x64 的四个 OpenH264 静态库均包含汇编对象。")


def main(messages):
    paths = set()
    for line in messages:
        event = json.loads(line)
        if event["reason"] == "build-script-executed" and "#openh264-sys2@" in event["package_id"]:
            paths.add(Path(event["out_dir"]))
    if len(paths) != 1:
        raise SystemExit(f"预期本次构建包含一份 OpenH264，实际为 {len(paths)} 份")
    check(paths.pop())


if __name__ == "__main__":
    main(sys.stdin)
