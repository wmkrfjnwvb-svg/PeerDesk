#!/usr/bin/env python3
"""控制端放大显示远程画面时字被抹软了多少：双线性 vs Catmull-Rom（见 docs/research/V1-display.md）。

用法：
  python3 -I scripts/display-sharpness.py 截图.png [截图.png ...]
  # 再用显卡（Mesa 也行）跑一遍 crates/media/src/gl.rs 里的着色器，和这里的参考实现逐像素比：
  python3 -I scripts/display-sharpness.py --shader crates/media/src/gl.rs 截图.png

截图要无损（PNG，或从无损录屏里抽的帧），内容要是真实的文字界面（代码、网页、终端）。
量两个数：
- 边缘陡度：放大后每个像素的平均梯度（换算回源像素的尺度）占原图的百分比。双线性在小数位置取两个像素的平均，
  笔画边缘变缓；1:1 显示是 100%。
- 往返 PSNR：放大后再按面积缩回原尺寸，和原图比。插值丢掉的细节越多越低；1:1 显示是无穷大。
--shader 需要 moderngl（pip install moderngl），用 EGL 建无窗口的上下文。
"""
import re
import sys

import numpy as np
from PIL import Image

SCALES = (1.09, 1.2, 1.5)


def kern_linear(t):
    t = np.abs(t)
    return np.where(t < 1, 1 - t, 0.0)


def kern_catmull_rom(t):
    t = np.abs(t)
    a = -0.5
    return np.where(
        t < 1,
        (a + 2) * t**3 - (a + 3) * t**2 + 1,
        np.where(t < 2, a * t**3 - 5 * a * t**2 + 8 * a * t - 4 * a, 0.0),
    )


def up_matrix(n, m, kern, taps):
    """n 个源像素放大成 m 个：输出像素中心对应的源坐标和着色器一样（像素中心对像素中心，边缘夹紧）。"""
    s = m / n
    out = np.zeros((m, n))
    for o in range(m):
        u = (o + 0.5) / s - 0.5
        b = int(np.floor(u))
        for j in range(b - taps + 1, b + taps + 1):
            out[o, min(max(j, 0), n - 1)] += kern(u - j)
    return out


def area_matrix(m, n):
    """m 个像素按面积缩回 n 个。"""
    s = m / n
    out = np.zeros((n, m))
    for i in range(n):
        a, b = i * s, (i + 1) * s
        for o in range(int(np.floor(a)), min(int(np.ceil(b)), m)):
            out[i, o] = max(0.0, min(b, o + 1) - max(a, o))
        out[i] /= out[i].sum()
    return out


def upscale(img, size, kern, taps):
    h, w = img.shape
    return up_matrix(h, size[1], kern, taps) @ img @ up_matrix(w, size[0], kern, taps).T


def gradient(x):
    return np.abs(np.diff(x, axis=1)).mean() + np.abs(np.diff(x, axis=0)).mean()


def psnr(a, b):
    return 10 * np.log10(255**2 / np.mean((a - b) ** 2))


FILTERS = (("双线性", kern_linear, 1), ("Catmull-Rom", kern_catmull_rom, 2))


def measure(path):
    img = np.asarray(Image.open(path).convert("L"), dtype=np.float64)[:540, :960]
    h, w = img.shape
    for s in SCALES:
        size = (int(round(w * s)), int(round(h * s)))
        cells = []
        for name, kern, taps in FILTERS:
            up = np.clip(upscale(img, size, kern, taps), 0, 255)
            back = area_matrix(size[1], h) @ up @ area_matrix(size[0], w).T
            steep = gradient(up) * (size[0] / w) / gradient(img) * 100
            cells.append(f"{name} 边缘陡度 {steep:.0f}%、往返 PSNR {psnr(back, img):.1f} dB")
        print(f"{path} 放大 {s}：" + "；".join(cells))


def shader_check(gl_rs, path):
    import moderngl

    src = open(gl_rs, encoding="utf-8").read()

    def const(name):
        return re.search(r"const " + name + r': &str = r"(.*?)";', src, re.S).group(1)

    img = np.ascontiguousarray(np.asarray(Image.open(path).convert("L"), dtype=np.uint8)[:540, :960])
    h, w = img.shape
    ctx = moderngl.create_standalone_context(backend="egl")
    print("GL", ctx.info["GL_RENDERER"], ctx.info["GL_VERSION"])
    worst = 0.0
    for version in ("#version 140\n", "#version 330 core\n"):
        prog = ctx.program(vertex_shader=version + const("VERTEX"), fragment_shader=version + const("FRAGMENT"))
        y = ctx.texture((w, h), 1, img.tobytes())
        uv = ctx.texture((w // 2, h // 2), 2, np.full((h // 2, w // 2, 2), 128, np.uint8).tobytes())
        for t in (y, uv):
            t.filter = (moderngl.LINEAR, moderngl.LINEAR)
            t.repeat_x = t.repeat_y = False
        y.use(0)
        uv.use(1)
        prog["u_y"], prog["u_uv"] = 0, 1
        vao = ctx.vertex_array(prog, [])
        for s in (1.0,) + SCALES:
            size = (int(round(w * s)), int(round(h * s)))
            fbo = ctx.framebuffer(color_attachments=[ctx.texture(size, 4)])
            fbo.use()
            for sharp, (name, kern, taps) in enumerate(FILTERS):
                prog["u_sharp"] = sharp
                fbo.clear()
                vao.render(moderngl.TRIANGLE_STRIP, vertices=4)
                got = np.frombuffer(fbo.read(components=3), np.uint8).reshape(size[1], size[0], 3)[::-1, :, 1]
                # 色度中性时 R=G=B=1.164×(Y−16)
                want = np.clip(1.1640625 * (upscale(img.astype(np.float64), size, kern, taps) - 16.0), 0, 255)
                d = np.abs(got.astype(np.float64) - want)[2:-2, 2:-2]
                worst = max(worst, d.max())
                print(f"{version.strip()} 放大 {s} {name}：和参考最多差 {d.max():.1f}，平均 {d.mean():.3f}")
    # 纹理线性过滤的权重只有 8 位精度，差 2–3 级以内算一致
    if worst > 3:
        sys.exit(f"着色器和参考实现对不上：最多差 {worst:.1f}")


def main(args):
    if args[:1] == ["--shader"]:
        shader_check(args[1], args[2])
        return
    for path in args:
        measure(path)


if __name__ == "__main__":
    main(sys.argv[1:])
