#!/usr/bin/env python3
"""“其他”类像素（照片）改用有损编码要多少字节：JPEG 代理量尺。

analyze 在 FOLIO_DUMP_OTHER 下把“其他”格子（16×16，BGR）原样写到 out/<场景>.tiles（第 0 帧在 .tiles.f0）。
这里把格子拼成一张图（每行 64 格，格子边界和 JPEG 的 8×8 块对齐），用 4:4:4 的 JPEG 压，
取亮度 PSNR ≥ 45 dB 的最低质量档，报告实际字节数。这是真实编码器的真实字节，但只是代理：
真正的 Folio 图像层会不一样（可能更好，也要付格子寻址的开销）。
结果写到 out/lossy.json，summarize.py 会读。用完删掉 .tiles 文件。
用法：lossy_proxy.py 场景名...
"""
import io, json, os, sys
import numpy as np
from PIL import Image

HERE = os.path.dirname(os.path.abspath(__file__))


def luma(a):
    return 0.114 * a[:, :, 0] + 0.587 * a[:, :, 1] + 0.299 * a[:, :, 2]


def measure(path):
    raw = np.fromfile(path, dtype=np.uint8)
    n = len(raw) // 768
    if n == 0:
        return dict(tiles=0, raw=0, jpeg=0, q=None, psnr=None)
    t = raw[: n * 768].reshape(n, 16, 16, 3)
    cols = 64
    rows = -(-n // cols)
    canvas = np.zeros((rows * 16, cols * 16, 3), dtype=np.uint8)
    for i in range(n):
        canvas[(i // cols) * 16:(i // cols) * 16 + 16, (i % cols) * 16:(i % cols) * 16 + 16] = t[i]
    rgb = canvas[:, :, ::-1]
    best = None
    for q in (60, 70, 80, 85, 90, 93, 95, 97):
        buf = io.BytesIO()
        Image.fromarray(rgb).save(buf, "JPEG", quality=q, subsampling=0)
        dec = np.array(Image.open(io.BytesIO(buf.getvalue())).convert("RGB"))[:, :, ::-1]
        mse = np.mean((luma(canvas.astype(float)) - luma(dec.astype(float))) ** 2)
        psnr = 99.0 if mse == 0 else 10 * np.log10(255 ** 2 / mse)
        best = dict(tiles=n, raw=n * 768, jpeg=len(buf.getvalue()), q=q, psnr=round(float(psnr), 2))
        if psnr >= 45.0:
            break
    return best


out = {}
res = os.path.join(HERE, "out", "lossy.json")
if os.path.exists(res):
    out = json.load(open(res))
for s in sys.argv[1:]:
    p = os.path.join(HERE, "out", s + ".tiles")
    out[s] = dict(rest=measure(p), first=measure(p + ".f0"))
    print(s, out[s])
    os.remove(p)
    os.remove(p + ".f0")
json.dump(out, open(res, "w"), indent=1)
