"""显式运行的 Linux 离线实测。只用新建的两个 Xvfb，不访问现有显示、Podman 或键鼠。"""

from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager
import os
from pathlib import Path
import select
import shutil
import subprocess
import tempfile
import time
from unittest.mock import patch

import sandbox_preview as preview


@contextmanager
def private_screen():
    with tempfile.TemporaryDirectory() as directory:
        rd, wr = os.pipe()
        argv = [shutil.which("Xvfb"), "-displayfd", str(wr), "-screen", "0", "1280x720x24",
                "-nolisten", "tcp", "-noreset", "-fbdir", directory]
        env = {"HOME": directory, "PATH": "/usr/bin:/bin"}
        with subprocess.Popen(argv, pass_fds=[wr], env=env, stdin=subprocess.DEVNULL) as server:
            os.close(wr)
            try:
                if not select.select([rd], [], [], 4)[0]:
                    raise TimeoutError
                number = os.read(rd, 32).decode("ascii").strip()
                if not number.isdecimal() or server.poll() is not None:
                    raise ValueError
                path = "/tmp/.X11-unix/X" + number
                if any(preview.peer(address)[0] != server.pid for address in (path, "\0" + path)):
                    raise ValueError
                env["DISPLAY"] = ":" + number
                yield env, Path(directory) / "Xvfb_screen0"
            finally:
                os.close(rd)
                server.terminate()
                try:
                    server.wait(timeout=3)
                except subprocess.TimeoutExpired:
                    server.kill()


def main():
    guest = {}
    exec(preview.PIN + preview.READ, guest)
    with private_screen() as (env, source), guest["pin"](source) as handle:
        for color in ("123456", "abcdef"):
            subprocess.run(["/usr/bin/xsetroot", "-solid", "#" + color], env=env,
                           stdin=subprocess.DEVNULL, timeout=3, check=True)
            pixels = preview.ppm(guest["stable_frame"](handle))
            if pixels != b"P6\n1280 720\n255\n" + bytes.fromhex(color) * (1280 * 720):
                raise ValueError("来宾画面与测试色不符")
        with private_screen() as (local, output), patch.dict(os.environ, local, clear=True), \
                patch.object(preview, "environment", return_value=dict(local, XDG_RUNTIME_DIR=local["HOME"])), \
                ThreadPoolExecutor(1) as worker:
            start = time.monotonic()
            window = worker.submit(preview.show, preview.local_display(), "b" * 64, pixels)
            # 只检查本测试新建的第二个 Xvfb 文件，不连接现有桌面。
            shown = False
            while time.monotonic() - start < 5 and not window.done():
                time.sleep(0.1)
                if preview.ppm(output.read_bytes()).count(bytes.fromhex(color)) >= 640 * 360:
                    shown = True
                    break
            window.result()
            if not shown:
                raise ValueError("预览窗口未显示测试色")
            elapsed = time.monotonic() - start
            if not 15 <= elapsed < 20:
                raise ValueError("自动关闭时间不符")
            print(f"双显示测试通过。两帧颜色逐字节一致，预览在 {elapsed:.2f} 秒后关闭。")


if __name__ == "__main__":
    main()
