"""放大显示的回归测试。需要 numpy、Pillow、moderngl 和离屏 EGL。

沿用 display-sharpness.py 的像素参考和最大 3 级误差。对比不同缩放率下
移动的高对比边缘，检查下方静止条纹是否随上方运动而变。使用合成图案。
"""
from pathlib import Path
import re
import runpy
import unittest

import moderngl
import numpy as np

HERE = Path(__file__).resolve().parent
REFERENCE = runpy.run_path(str(HERE / "display-sharpness.py"))
GL = (HERE.parent / "crates/media/src/gl.rs").read_text(encoding="utf-8")
WIDTH, HEIGHT = 270, 54


def shader(name):
    code = re.search(r'const ' + name + r': &str = r"(.*?)";', GL, re.S)
    return "#version 330 core\n" + code.group(1)


def positions():
    """每帧移动一个源像素，覆盖不同亚像素相位。"""
    return np.where(np.arange(WIDTH) < np.arange(60, 160)[:, None], 42, 213).astype(np.uint8)


def motion_stats(edge):
    """从边缘两侧平台亮度和总亮度估计边界位置，并量速度和最陡笔画的波动。"""
    low, high = edge[:, :1], edge[:, -1:]
    pos = ((high - edge) / (high - low)).sum(axis=1)
    contrast = np.diff(edge, axis=1).max(axis=1)
    return np.std(np.diff(pos)), np.std(contrast)


class DisplayMotion(unittest.TestCase):
    def setUp(self):
        self.ctx = moderngl.create_standalone_context(backend="egl")
        self.addCleanup(self.ctx.release)
        program = self.ctx.program(vertex_shader=shader("VERTEX"), fragment_shader=shader("FRAGMENT"))
        self.y = self.ctx.texture((WIDTH, HEIGHT), 1)
        self.uv = self.ctx.texture((WIDTH // 2, HEIGHT // 2), 2, bytes([128]) * (WIDTH * HEIGHT // 2))
        for i, texture in enumerate((self.y, self.uv)):
            texture.filter = (moderngl.LINEAR, moderngl.LINEAR)
            texture.repeat_x = texture.repeat_y = False
            texture.use(i)
        program["u_y"], program["u_uv"], program["u_sharp"] = 0, 1, 1
        self.vao = self.ctx.vertex_array(program, [])

    def render(self, size):
        image = np.full((HEIGHT, WIDTH), 128, dtype=np.uint8)
        image[HEIGHT * 2 // 3:, ::2] = 42
        target = self.ctx.framebuffer(color_attachments=[self.ctx.texture(size, 4)])
        target.use()
        edges = []
        previous = None
        for row in positions():
            image[:HEIGHT // 2] = row
            self.y.write(image.tobytes())
            self.vao.render(moderngl.TRIANGLE_STRIP, vertices=4)
            rgb = np.frombuffer(target.read(components=3), np.uint8)
            green = rgb.reshape(size[1], size[0], 3)[::-1, :, 1]
            static = green[size[1] * 3 // 4:, :]
            self.assertGreater(np.ptp(static), 0)
            if previous is not None:
                np.testing.assert_array_equal(static, previous)
            previous = static.copy()
            edges.append(green[size[1] // 4].astype(float))
        target.release()
        return np.stack(edges)

    def test_moving_edge_does_not_change_the_static_lower_band(self):
        # 14/9 即 1440×900 显示到 2240×1400。等比缩小测试视口，保留采样相位。
        for scale in (1.0, 1.3, 14 / 9, 2.0):
            with self.subTest(scale=scale):
                size = (round(WIDTH * scale), round(HEIGHT * scale))
                got = self.render(size)
                matrix = REFERENCE["up_matrix"](WIDTH, size[0], REFERENCE["kern_catmull_rom"], 2)
                ideal = (positions() @ matrix.T - 16) * 1.1640625
                self.assertLessEqual(np.abs(got - ideal).max(), 3.0)
                speed, contrast = motion_stats(got)
                print(f"{scale:.4f} 倍，位移标准差 {speed:.4f} px，边缘对比度标准差 {contrast:.3f}")


if __name__ == "__main__":
    unittest.main()
