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
    print("已核实 Linux x64 的四个 OpenH264 静态库均包含汇编对象。", file=sys.stderr)


def main(messages):
    paths = set()
    client = None
    for line in messages:
        event = json.loads(line)
        if event["reason"] == "build-script-executed" and "#openh264-sys2@" in event["package_id"]:
            paths.add(Path(event["out_dir"]))
        if event["reason"] == "compiler-artifact" and event["target"]["name"] == "peerdesk" and event["executable"]:
            if event["profile"]["opt_level"] != "3":
                raise SystemExit("Linux 客户端最终链接没有启用速度优化")
            client = Path(event["executable"])
    if len(paths) != 1:
        raise SystemExit(f"预期本次构建包含一份 OpenH264，实际为 {len(paths)} 份")
    check(paths.pop())
    if client is None or not client.is_file():
        raise SystemExit("找不到本次编译生成的 peerdesk 客户端")
    # 只将 Cargo 记录的产物路径交给打包脚本，不能检查一个目录却复制另一个目录。
    print(client)


if __name__ == "__main__":
    main(sys.stdin)
