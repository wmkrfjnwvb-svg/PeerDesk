"""本机只读单帧预览。来宾的 XWD 只允许一种布局，不向界面传递任何来宾元数据。"""

import struct

LABEL = "org.peerdesk.preview"
WIDTH, HEIGHT = 1280, 720
HEADER = struct.pack(">25I", 160, 7, 2, 24, WIDTH, HEIGHT, 0, 0, 32, 0, 32, 32,
                     WIDTH * 4, 4, 0xff0000, 0xff00, 0xff, 8, 256, 256, WIDTH, HEIGHT, 0, 0, 0)
PIXELS = 160 + 256 * 12
FRAME_SIZE = PIXELS + WIDTH * HEIGHT * 4


def ppm(frame):
    if len(frame) != FRAME_SIZE or not frame.startswith(HEADER):
        raise ValueError
    rgb = bytearray(WIDTH * HEIGHT * 3)
    for channel in range(3):
        rgb[channel::3] = frame[PIXELS + 2 - channel::4]
    return f"P6\n{WIDTH} {HEIGHT}\n255\n".encode("ascii") + rgb


# 只在来宾中使用。PID 1 在启动应用前固定原文件、立即移除目录项。
FILE = f"FRAME_SIZE = {FRAME_SIZE}\nframe_fd = 42\n" + r"""
import os
import stat

def check_file(source, links):
    info = os.fstat(source.fileno())
    if (not stat.S_ISREG(info.st_mode) or info.st_uid != os.getuid()
            or info.st_nlink != links or info.st_size != FRAME_SIZE):
        raise ValueError
"""

PIN = FILE + r"""
def pin(path):
    directory = os.open(path.parent, os.O_DIRECTORY | os.O_NOFOLLOW)
    try:
        fd = os.open(path.name, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK, dir_fd=directory)
        source = os.fdopen(fd, "rb")
        try:
            check_file(source, 1)
            os.unlink(path.name, dir_fd=directory)
            check_file(source, 0)
            return source
        except BaseException:
            source.close()
            raise
    finally:
        os.close(directory)
"""

READ = FILE + r"""
def stable_frame(source):
    check_file(source, 0)
    first = os.pread(source.fileno(), FRAME_SIZE, 0)
    if len(first) != FRAME_SIZE or first != os.pread(source.fileno(), FRAME_SIZE, 0):
        raise ValueError
    return first
"""
