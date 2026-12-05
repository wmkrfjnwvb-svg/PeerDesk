#!/usr/bin/env python3
"""在终端里像 less 那样翻一个文件：逐行滚、翻半页、翻整页、往回滚，带停顿。

CI 上不注入键鼠，没法给真的 less 按键，所以这里直接往终端写 less 翻页时写的那些字节：
往下一行是“清掉提示行、写一行、换行（终端整屏上滚）、重画提示符”；往上一行是“光标回左上角、
反向换行（终端整屏下滚）、写一行、重画提示符”。终端里发生的事（滚动、重画）和真的 less 一样。
节奏照抄 scenes.sh 的 less_keys。用法：pager.py 文件（可以带颜色转义） 时长秒
"""
import shutil, sys, time
import vt

vt.setup()
path, dur = sys.argv[1], float(sys.argv[2])
lines = open(path, encoding="utf-8", errors="replace").read().split("\n")
time.sleep(0.3)
cols, rows = shutil.get_terminal_size((120, 40))
page = rows - 1
out = sys.stdout
top = 0  # 屏幕第一行对应文件的第几行


def prompt():
    out.write("\x1b[%d;1H\x1b[K\x1b[0m:" % rows)


def down(n=1):
    global top
    for _ in range(n):
        if top + page >= len(lines):
            return
        out.write("\r\x1b[K" + lines[top + page] + "\x1b[0m\n:")
        top += 1
    out.flush()


def up(n=1):
    global top
    for _ in range(n):
        if top == 0:
            return
        top -= 1
        out.write("\x1b[H\x1bM" + lines[top] + "\x1b[0m")
        prompt()
    out.flush()


# 长行不折行（相当于 less -S），先画第一屏
out.write("\x1b[?7l\x1b[2J\x1b[H" + "\x1b[0m\n".join(lines[:page]) + "\x1b[0m\n:")
out.flush()
vt.wait_go()
t0 = time.time()
# [动作, 次数, 每次间隔秒, 做完停多久秒]
plan = [("j", 8, 0.12, 2.0), ("space", 1, 0, 2.5), ("j", 20, 0.06, 2.0), ("d", 1, 0, 1.5),
        ("d", 1, 0, 2.0), ("k", 10, 0.08, 2.0), ("space", 1, 0, 2.5), ("j", 30, 0.05, 2.5),
        ("b", 1, 0, 2.0), ("space", 1, 0, 2.5), ("j", 15, 0.1, 2.0), ("space", 1, 0, 3.0)]
for act, n, gap, pause in plan:
    if time.time() - t0 > dur:
        break
    for _ in range(n):
        if act == "j":
            down()
        elif act == "k":
            up()
        elif act == "space":
            down(page)
        elif act == "d":
            down(page // 2)
        elif act == "b":
            up(page)
        time.sleep(gap)
    time.sleep(pause)
time.sleep(600)
