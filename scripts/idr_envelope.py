"""仅供离线复验。用已安装的 OpenH264 做首图无损外封测量，无协议或产品入口。"""
import argparse
import csv
import hashlib
import math
from pathlib import Path
import statistics
import struct
import sys
import time
import zlib


MAX_IDR = 8 * 1024**2 - 6
# 也要测量会变大的对照包，给 zlib 封装和不可压缩块留 64 KiB。
MAX_PACKET = 8 * 1024**2 + 65536
HEADER = struct.Struct(">4sI")
ROOT = Path(__file__).resolve().parents[1]
OCCT = Path("/usr/share/opencascade/data/images")


def wire(length):
    """参数为帧头之后的长度。每个原始数据报最多承载 1162 B。"""
    size = 6 + length
    return size + 32 * ((size + 1161) // 1162)


def choose(profile, raw_wire, zip_wire):
    return min(raw_wire, zip_wire) if profile == 66 else raw_wire


def pack(data):
    if not 0 < len(data) <= MAX_IDR:
        raise ValueError("IDR 超出资源限制")
    return HEADER.pack(b"IDZ1", len(data)) + zlib.compress(data, 6)


def unpack(packet):
    if not HEADER.size < len(packet) <= MAX_PACKET:
        raise ValueError("外封长度无效")
    magic, size = HEADER.unpack_from(packet)
    if magic != b"IDZ1" or not 0 < size <= MAX_IDR:
        raise ValueError("标记或解压长度无效")
    stream = zlib.decompressobj()
    try:
        data = stream.decompress(packet[HEADER.size:], size)
    except zlib.error as error:
        raise ValueError("zlib 解码失败") from error
    if len(data) != size or not stream.eof or stream.unused_data or stream.unconsumed_tail:
        raise ValueError("解压长度或流边界不符")
    return data


def sharp(db):
    return math.isfinite(db) and db >= 38.0


def verify(frame, profile):
    import numpy as np
    import idr_probe_codec as codec
    reference = codec.display(frame)
    size = frame[0].shape
    for count, qp in enumerate((25, 24, 20, 12), 1):
        data = codec.encode(frame, profile, qp)
        if len(data) > MAX_IDR:
            raise ValueError("首图超限")
        decoded = codec.decode(data, size)
        diff = reference.astype(np.float64) - codec.display(decoded)
        mse = np.mean((diff @ [0.299, 0.587, 0.114]) ** 2)
        db = 99.0 if mse <= 1e-9 else 10 * math.log10(255**2 / mse)
        if sharp(db):
            return data, decoded, qp, count, db
    raise ValueError("未取得 38 dB 首图")


def measure(name, rgb, profile, repeats):
    import numpy as np
    import idr_probe_codec as codec
    frame = codec.planes(rgb)
    data, decoded, qp, count, db = verify(frame, profile)
    wrapped = pack(data)
    restored = unpack(wrapped)
    if restored != data:
        raise ValueError("IDR 字节不一致")
    again = codec.decode(restored, frame[0].shape)
    if any(not np.array_equal(a, b) for a, b in zip(decoded, again)):
        raise ValueError("独立解码结果不一致")
    writes, reads = [], []
    for _ in range(repeats):
        start = time.thread_time_ns()
        packet = pack(data)
        middle = time.thread_time_ns()
        original = unpack(packet)
        end = time.thread_time_ns()
        if original != data:
            raise ValueError("计时往返不一致")
        writes.append((middle - start) / 1000)
        reads.append((end - middle) / 1000)
    raw, zipped = wire(len(data)), wire(len(wrapped))
    return dict(sample=name, width=rgb.shape[1], height=rgb.shape[0], profile=profile,
                requested_qp=qp, attempts=count, db=db, idr=len(data), wrapped=len(wrapped),
                raw_wire=raw, zip_wire=zipped, chosen=choose(profile, raw, zipped),
                pack_cpu_us=statistics.median(writes), unpack_cpu_us=statistics.median(reads),
                rgb_sha256=hashlib.sha256(rgb.tobytes()).hexdigest(),
                idr_sha256=hashlib.sha256(data).hexdigest())


def read(path):
    import numpy as np
    from PIL import Image
    with Image.open(path) as image:
        if max(image.size) > 4096 or image.width * image.height > 3840 * 2160:
            raise ValueError("样本过大")
        white = Image.new("RGBA", image.size, "white")
        white.alpha_composite(image.convert("RGBA"))
        return np.asarray(white.convert("RGB"))


def samples(suite, photos):
    if suite == "occt":
        if not OCCT.is_dir():
            raise FileNotFoundError("缺少 occt-misc 图片目录")
        for p in sorted(OCCT.iterdir()):
            if p.suffix.lower() not in {".jpg", ".jpeg", ".gif", ".bmp", ".png"} or p.name == "salome_interface04.jpg":
                continue
            rgb = read(p)
            h, w = rgb.shape[:2]
            if min(h, w) >= 128:
                yield p.name, rgb[:h & ~1, :w & ~1]
        return
    console = read(ROOT / "docs/console.png")
    icons = read(ROOT / "packaging/icons/preview.png")
    yield "console", console
    yield "icons", icons
    if suite == "repo":
        return
    if photos is None:
        raise ValueError("rows 需 --photos 指定 china.jpg 和 flower.jpg 所在目录")
    wall = read("/usr/share/backgrounds/xfce/xfce-blue.jpg")[360:1440, 480:2400]
    salome = read(OCCT / "salome_interface04.jpg")
    china, flower = read(photos / "china.jpg"), read(photos / "flower.jpg")
    yield "wall", wall
    yield "salome", salome
    yield "china", china[:426]
    first = wall.copy()
    first[133:907, 48:1072] = console[:774, :1024]
    first[30:457, 1150:1790] = china
    first[509:1047, 1110:1800] = salome
    yield "mix1", first
    second = console[:1080, :1920].copy()
    second[:427, 1280:] = china
    second[427:854, 1280:] = flower
    second[854:, 1280:] = icons[:226, :640]
    yield "mix2", second


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--suite", choices=("repo", "rows", "occt"), default="repo")
    parser.add_argument("--photos", type=Path)
    args = parser.parse_args()
    writer = None
    for name, rgb in samples(args.suite, args.photos):
        for profile in (66, 77):
            try:
                row = measure(name, rgb, profile, 9)
            except (ValueError, RuntimeError) as error:
                raise SystemExit(f"{name} profile={profile} 测量失败，结果不完整。{error}") from error
            if writer is None:
                writer = csv.DictWriter(sys.stdout, fieldnames=row, lineterminator="\n")
                writer.writeheader()
            writer.writerow(row)
    if writer is None:
        raise SystemExit("没有可测量的样本")


if __name__ == "__main__":
    main()
