"""终端场景脚本的共用准备：只在 CI 采集（命令行最后带 --folio=配置文件）时生效，Linux 的 scenes.sh 不受影响。

配置走命令行不走环境变量：Windows Terminal 开标签页时默认从注册表重建环境变量，父进程设的传不进来。
配置文件是 JSON：title（窗口标题）、geom（"行;列"）、go（“开始”文件的路径）。

- Windows 的老控制台（conhost）默认不认转义序列，先打开；
- 用转义序列设窗口标题（切换场景靠标题找窗口）、窗口的行列数和位置（不靠键鼠，也不靠系统的自动化权限）；
- 等“开始”文件出现再往下走：内容和录制对齐，录制开头留一小段静止。
"""
import json, os, sys, time

CFG = {}


def setup():
    for a in list(sys.argv):
        if a.startswith("--folio="):
            sys.argv.remove(a)
            CFG.update(json.load(open(a[8:], encoding="utf-8")))
    title = CFG.get("title")
    if not title:
        return
    if os.name == "nt":
        import ctypes
        k = ctypes.windll.kernel32
        h = k.GetStdHandle(-11)
        mode = ctypes.c_uint32()
        if k.GetConsoleMode(h, ctypes.byref(mode)):
            k.SetConsoleMode(h, mode.value | 0x0004)  # ENABLE_VIRTUAL_TERMINAL_PROCESSING
    try:
        sys.stdout.reconfigure(encoding="utf-8", errors="replace")
    except (AttributeError, ValueError):
        pass
    seq = "\x1b]0;" + title + "\x07"
    geom = CFG.get("geom")  # "行;列"
    if geom:
        seq += "\x1b[3;40;40t\x1b[8;" + geom + "t"
    sys.stdout.write(seq + "\x1b[2J\x1b[H")
    sys.stdout.flush()
    time.sleep(0.5)


def wait_go():
    go = CFG.get("go")
    if not go:
        return
    for _ in range(1200):
        if os.path.exists(go):
            return
        time.sleep(0.05)
