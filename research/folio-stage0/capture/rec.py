#!/usr/bin/env python3
"""在伪终端里跑一条真实命令，把输出连同时间戳记成 JSONL，供场景回放。

用法：rec.py 列数 行数 输出文件 命令...
回放时字节和节奏都与真实运行一致（颜色、进度条都在）。
"""
import fcntl, json, os, pty, select, struct, sys, termios, time

cols, rows, out = int(sys.argv[1]), int(sys.argv[2]), sys.argv[3]
cmd = sys.argv[4:]
pid, fd = pty.fork()
if pid == 0:
    os.environ["TERM"] = "xterm-256color"
    os.execvp(cmd[0], cmd)
fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", rows, cols, 0, 0))
t0 = time.time()
with open(out, "w") as f:
    while True:
        r, _, _ = select.select([fd], [], [], 1.0)
        if fd in r:
            try:
                data = os.read(fd, 65536)
            except OSError:
                break
            if not data:
                break
            f.write(json.dumps([round(time.time() - t0, 4), data.hex()]) + "\n")
        else:
            try:
                if os.waitpid(pid, os.WNOHANG)[0]:
                    break
            except ChildProcessError:
                break
