"""本机只读单帧预览。来宾的 XWD 只允许一种布局，不向界面传递任何来宾元数据。"""

import os
import re
import selectors
import signal
import socket
import stat
import struct
import subprocess
import time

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

CAPTURE = READ + r"""
import resource
import signal
signal.alarm(3)
resource.setrlimit(resource.RLIMIT_CORE, (0, 0))
resource.setrlimit(resource.RLIMIT_FSIZE, (0, 0))
resource.setrlimit(resource.RLIMIT_CPU, (2, 2))
resource.setrlimit(resource.RLIMIT_AS, (96 << 20, 96 << 20))
require(os.getpid() != 1)
os.environ.clear()
ready = os.lstat("/tmp/guest/.ready")
require(stat.S_ISREG(ready.st_mode) and ready.st_size == 0 and ready.st_uid == os.getuid())
# 唯一允许的入口是已通过隔离检查的 PID 1 持有的固定文件描述符。
path = f"/proc/1/fd/{frame_fd}"
require(os.readlink(path) == "/tmp/guest/Xvfb_screen0 (deleted)")
with open(path, "rb") as source:
    sys.stdout.buffer.write(stable_frame(source))
"""


def environment():
    # 不接受调用者提供的容器引擎、会话总线、代理、库路径或显示凭据。
    import pwd
    uid = os.geteuid()
    account = pwd.getpwuid(uid)
    return {"PATH": "/usr/bin:/bin", "HOME": account.pw_dir, "USER": account.pw_name,
            "XDG_RUNTIME_DIR": f"/run/user/{uid}"}


def read_pipe(stream, limit, deadline, timeout):
    data = bytearray()
    with selectors.DefaultSelector() as selector:
        selector.register(stream, selectors.EVENT_READ)
        while len(data) <= limit:
            left = deadline - time.monotonic()
            if left <= 0 or not selector.select(left):
                raise subprocess.TimeoutExpired("preview", timeout)
            chunk = os.read(stream.fileno(), min(65536, limit + 1 - len(data)))
            if not chunk:
                return bytes(data)
            data.extend(chunk)
    raise ValueError


def bounded(argv, limit, timeout):
    deadline = time.monotonic() + timeout
    with subprocess.Popen(argv, cwd="/", env=environment(), start_new_session=True,
                          stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                          stderr=subprocess.DEVNULL) as child:
        try:
            data = read_pipe(child.stdout, limit, deadline, timeout)
            if child.wait(timeout=deadline - time.monotonic()) != 0:
                raise subprocess.CalledProcessError(child.returncode, "preview")
            return data
        except BaseException:
            if child.returncode is None:
                try:
                    os.killpg(child.pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
            raise


def peer(address):
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as connection:
        connection.settimeout(1)
        connection.connect(address)
        pid, uid, _ = struct.unpack("iII", connection.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED, 12))
        if pid <= 0 or uid not in (0, os.geteuid()):
            raise ValueError
        return pid, uid


def local_display():
    display = os.environ.get("DISPLAY", "")
    if not re.fullmatch(":(0|[1-9][0-9]{0,3})", display):
        raise ValueError
    path = "/tmp/.X11-unix/X" + display[1:]
    info = os.lstat(path)
    if not stat.S_ISSOCK(info.st_mode) or info.st_uid not in (0, os.geteuid()):
        raise ValueError
    # Linux Xlib 可能先连接抽象地址，要求两种地址属于同一台本机显示服务器。
    owner = peer(path)
    if owner != peer("\0" + path):
        raise ValueError
    return display, owner


WINDOW = r"""
import resource
import sys
resource.setrlimit(resource.RLIMIT_CORE, (0, 0))
resource.setrlimit(resource.RLIMIT_FSIZE, (0, 0))
resource.setrlimit(resource.RLIMIT_CPU, (5, 5))
resource.setrlimit(resource.RLIMIT_AS, (256 << 20, 256 << 20))
import tkinter as tk
root = tk.Tk()
root.tk.call("rename", "send", "")
root.title("PeerDesk · 只读快照 · " + sys.argv[1])
image = tk.PhotoImage(data=sys.stdin.buffer.read(), format="PPM")
if root.winfo_screenwidth() < image.width() + 32 or root.winfo_screenheight() < image.height() + 100:
    image = image.subsample(2)
bar = tk.Frame(root, padx=12, pady=8)
bar.pack(fill="x")
tk.Label(bar, text="来宾桌面 · 仅此一帧 · 15 秒后自动关闭").pack(side="left")
tk.Button(bar, text="关闭", command=root.destroy).pack(side="right")
tk.Label(root, image=image, borderwidth=0).pack()
root.after(15000, root.destroy)
root.mainloop()
"""


def private_file(info):
    return (stat.S_ISREG(info.st_mode) and info.st_uid == os.geteuid()
            and not info.st_mode & 0o077 and info.st_nlink == 1)


def window_environment(display):
    env = dict(environment(), DISPLAY=display)
    default = os.path.join(env["HOME"], ".Xauthority")
    auth = os.environ.get("XAUTHORITY", default)
    # 只让本地 Xlib 使用标准认证文件或本用户运行目录内的私有文件。
    if auth != default and os.path.dirname(auth) != env["XDG_RUNTIME_DIR"]:
        raise ValueError
    if os.path.realpath(auth) != auth:
        raise ValueError
    try:
        info = os.lstat(auth)
    except FileNotFoundError:
        if "XAUTHORITY" in os.environ:
            raise
        return env
    if not private_file(info):
        raise ValueError
    return dict(env, XAUTHORITY=auth)


def show(display, cid, pixels):
    if display != local_display():
        raise ValueError
    subprocess.run(["/usr/bin/python3", "-I", "-B", "-S", "-c", WINDOW, cid[:12]],
                   env=window_environment(display[0]), cwd="/", input=pixels,
                   stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=20, check=True)
