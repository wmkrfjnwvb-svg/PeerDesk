"""从标准输入核验三帧紧排的 420v（原始、候选、恢复），只报告取样区域的结论。"""

import argparse
import sys


REGIONS = ("wallpaper", "icon", "dock", "window")


def overlap(a, b):
    x, y, w, h = a
    left, top, width, height = b
    return x < left + width and left < x + w and y < top + height and top < y + h


def validate(parser, args):
    width, height = args.width, args.height
    if min(width, height) < 2 or (width | height) % 2 or width * height > 4096 * 2160:
        parser.error("宽高须为正偶数，总像素不超过 4096 × 2160")
    validate_regions(parser, args)


def validate_regions(parser, args):
    width, height = args.width, args.height
    used = []
    for name in REGIONS:
        rect = getattr(args, name)
        x, y, w, h = rect
        if any(overlap(rect, previous) for previous in used):
            parser.error(f"{name} 与其他取样区域重叠")
        used.append(rect)
        if min(x, y) < 0 or min(w, h) < 2 or x + w > width or y + h > height:
            parser.error(f"{name} 区域为空或越界")
        if (x | y | w | h) % 2:
            parser.error(f"{name} 区域须对齐 2×2 色度单元")


def rows(width, height, rect):
    x, y, w, h = rect
    # 420v 视频范围的黑色为 Y=16、Cb=Cr=128。每两个亮度行共用一行交错色度。
    for start, count, value in ((y, h, 16), (height + y // 2, h // 2, 128)):
        black = bytes([value]) * w
        for row in range(start, start + count):
            offset = row * width + x
            yield slice(offset, offset + w), black


def matches(parser, args, name, frames):
    original, candidate, restored = frames
    mismatch = False
    visible = False
    for span, black in rows(args.width, args.height, getattr(args, name)):
        baseline = original[span]
        if baseline != restored[span]:
            parser.error(f"{name} 原始与恢复帧不同，请重取静态样本")
        visible |= baseline != black
        expected = black if name == "wallpaper" else baseline
        mismatch |= candidate[span] != expected
    if not visible:
        parser.error(f"{name} 样本原本全黑，无法区分")
    return not mismatch


def main():
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("width", type=int)
    parser.add_argument("height", type=int)
    for name in REGIONS:
        parser.add_argument("--" + name, required=True, nargs=4, type=int,
                            metavar=("X", "Y", "W", "H"))
    args = parser.parse_args()
    validate(parser, args)
    size = args.width * args.height * 3 // 2
    data = memoryview(sys.stdin.buffer.read(3 * size + 1))
    if len(data) != 3 * size:
        parser.error("需要正好三帧紧排的 420v")
    frames = data[:size], data[size:2 * size], data[2 * size:]
    failed = [name for name in REGIONS if not matches(parser, args, name, frames)]
    if failed:
        print("FAIL 取样不符", *failed)
        return 1
    print("PASS 仅核验了指定的四个取样区域")
    return 0


if __name__ == "__main__":
    sys.exit(main())
