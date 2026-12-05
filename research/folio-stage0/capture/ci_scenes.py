#!/usr/bin/env python3
"""在 CI 的 Mac、Windows 机器上摆场景并无损采集（也能在 Linux 的 Xvfb 里跑，本地核对流程用）。

全程不注入键鼠：
- 终端内容由脚本自己往终端写（agent_stream.py、pager.py），窗口大小和标题用转义序列设；
- 网页自己滚（gen_pages.py 里的脚本，开始时刻写在页面旁边的 auto.js 里）；
- 切换窗口：macOS 用 `open -a 应用`，Windows 用 `grab win-top 标题`（改 Z 序）。

场景（每个缩放各一遍）：static_web、static_term（测 0a）、term_agent、term_scroll、web_cjk、web_code、switch。
缩放：macOS 是 1x 和 2x，Windows 是 100% 和 150%。机器给不了真的 2x/150% 时改用“模拟”
（浏览器强制设备缩放、终端字号放大），文件名带 sim，差别记在 meta.json 里。

用法：ci_scenes.py --grab grab程序 --root 仓库根目录 --out 输出目录 [--wt-dir Windows Terminal 解压目录]
      [--only 场景,场景] [--seconds 18] [--scales 1x,2x]
输出：每个场景一个 .fgp（无损录制）、一张 .png（中间一帧，给人看一眼）、meta.json、log.txt。
"""
import argparse, glob, json, os, platform, re, shutil, struct, subprocess, sys, time, zlib

HERE = os.path.dirname(os.path.abspath(__file__))
OS = {"Darwin": "mac", "Windows": "win", "Linux": "linux"}[platform.system()]
PY = sys.executable

ap = argparse.ArgumentParser()
ap.add_argument("--grab", required=True)
ap.add_argument("--root", required=True)
ap.add_argument("--out", required=True)
ap.add_argument("--wt-dir", default="")
ap.add_argument("--only", default="")
ap.add_argument("--scales", default="")
ap.add_argument("--seconds", type=float, default=18.0)
args = ap.parse_args()
GRAB = os.path.abspath(args.grab)
ROOT = os.path.abspath(args.root)
OUT = os.path.abspath(args.out)
WORK = os.path.join(OUT, "work")
PAGES = os.path.join(WORK, "pages")
os.makedirs(PAGES, exist_ok=True)
LOG = open(os.path.join(OUT, "log.txt"), "a", encoding="utf-8")
META = {"os": OS, "platform": platform.platform(), "scenes": [], "notes": []}


def log(*a):
    line = " ".join(str(x) for x in a)
    print(line, flush=True)
    LOG.write(line + "\n")
    LOG.flush()


def note(text):
    log("注意：" + text)
    META["notes"].append(text)


def run(cmd, timeout=120, check=False):
    """跑一条命令，输出记进日志，返回（退出码，输出）。"""
    try:
        p = subprocess.run(cmd, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=timeout)
        out = p.stdout.decode("utf-8", "replace")
        code = p.returncode
    except (OSError, subprocess.TimeoutExpired) as e:
        out, code = "跑不起来：%s" % e, -1
    log("$", " ".join(str(c) for c in cmd), "→", code)
    for l in out.strip().splitlines():
        log("  |", l)
    if check and code != 0:
        raise SystemExit("命令失败：%s" % cmd)
    return code, out


def grab(*a, **kw):
    return run([GRAB] + [str(x) for x in a], **kw)


def spawn(cmd, env=None):
    log("启动", " ".join(str(c) for c in cmd))
    e = dict(os.environ)
    e.update(env or {})
    return subprocess.Popen(cmd, env=e, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


def screen():
    """现在的画面尺寸（像素）和缩放，从 `grab env` 的输出里读。"""
    _, out = grab("env")
    m = re.search(r"显示器 \d+：(\d+)x(\d+)", out)
    w, h = (int(m.group(1)), int(m.group(2))) if m else (0, 0)
    s = re.search(r"缩放 ([\d.]+)(%?)", out)
    scale = float(s.group(1)) / (100.0 if s and s.group(2) else 1.0) if s else 1.0
    return w, h, scale, out


def bmp_to_png(bmp, png):
    """24 位 BMP 转 PNG（只用标准库）。"""
    d = open(bmp, "rb").read()
    off, w, h = struct.unpack_from("<I", d, 10)[0], *struct.unpack_from("<ii", d, 18)
    row = (w * 3 + 3) & ~3
    raw = bytearray()
    for y in range(h - 1, -1, -1):
        b = d[off + y * row : off + y * row + w * 3]
        rgb = bytearray(w * 3)
        rgb[0::3], rgb[1::3], rgb[2::3] = b[2::3], b[1::3], b[0::3]
        raw += b"\x00" + rgb

    def chunk(tag, body):
        return struct.pack(">I", len(body)) + tag + body + struct.pack(">I", zlib.crc32(tag + body))

    with open(png, "wb") as f:
        f.write(b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0))
                + chunk(b"IDAT", zlib.compress(bytes(raw), 9)) + chunk(b"IEND", b""))


# ───────────────────────────── 各系统怎么开终端、开浏览器、切窗口 ─────────────────────────────

class Sim:
    """这一轮缩放的做法。real：系统真的在这个缩放上；否则靠应用自己放大来模拟。"""
    def __init__(self, label, factor, real):
        self.label, self.factor, self.real = label, factor, real
        self.tag = label if real else label + "sim"
        # 模拟时应用要自己放大多少倍
        self.app = 1.0 if real else factor


class Base:
    browser_title = {"cjk": "K-pipeline", "code": "term crate"}

    def __init__(self):
        self.procs = []
        self.term_used = ""
        self.browser_used = ""

    def prepare(self):
        pass

    def scales(self):
        return [Sim("1x", 1.0, True)]

    def enter_scale(self, sim):
        return sim

    def term_cfg(self, title, go, rows, cols):
        """终端脚本的配置文件（见 vt.py），返回要加在命令行最后的参数。"""
        path = os.path.join(WORK, "term.json")
        with open(path, "w", encoding="utf-8") as f:
            json.dump({"title": title, "go": go, "geom": "%d;%d" % (rows, cols)}, f)
        return ["--folio=" + path]

    def page_url(self, page, start_ms):
        """写好自动滚动的开始时刻，返回页面地址。"""
        with open(os.path.join(PAGES, "auto.js"), "w") as f:
            f.write("window.FOLIO_AUTO=%d;" % start_ms)
        return "file://%s%s/%s.html" % ("/" if OS == "win" else "", PAGES.replace("\\", "/"), page)

    def cleanup(self):
        for p in self.procs:
            try:
                p.kill()
            except OSError:
                pass
        self.procs = []


class Linux(Base):
    """本地核对用：Xvfb + xterm + chromium。"""
    chrome = os.environ.get("CHROME", "/opt/pw-browsers/chromium-1243/chrome-linux64/chrome")

    def term(self, sim, title, go, script_args, rows, cols):
        fs = 11 * sim.app
        self.term_used = "xterm"
        self.procs.append(spawn(
            ["xterm", "-u8", "-fa", "DejaVu Sans Mono", "-fs", str(int(fs)), "-geometry", "%dx%d+40+30" % (cols, rows),
             "-bg", "#1e1e1e", "-fg", "#d4d4d4", "-xrm", "XTerm*allowTitleOps: true",
             "-e", PY, *script_args, *self.term_cfg(title, go, rows, cols)]))

    def browser(self, sim, page, start_ms, geom):
        x, y, w, h = geom
        prof = os.path.join(WORK, "chrome-prof")
        shutil.rmtree(prof, ignore_errors=True)
        self.browser_used = "chromium"
        self.procs.append(spawn(
            [self.chrome, "--no-sandbox", "--no-first-run", "--disable-gpu", "--user-data-dir=" + prof,
             "--force-device-scale-factor=%g" % sim.app, "--window-position=%d,%d" % (x, y),
             "--window-size=%d,%d" % (w, h), self.page_url(page, start_ms)]))

    def front(self, what):
        name = "folio-term" if what == "term" else self.browser_title[what]
        run(["bash", "-c", "xdotool search --name '%s' | tail -1 | xargs -r xdotool windowactivate" % name])

    def cleanup(self):
        super().cleanup()
        run(["pkill", "-f", "user-data-dir=" + WORK])


class Mac(Base):
    chrome = "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"

    def prepare(self):
        # 应用被杀掉后再开，不恢复上次的窗口（否则上一个场景的内容会回来）。
        run(["defaults", "write", "-g", "NSQuitAlwaysKeepsWindows", "-bool", "false"])
        for app in ("com.apple.Terminal", "com.apple.Safari", "com.google.Chrome"):
            run(["defaults", "write", app, "ApplePersistenceIgnoreState", "YES"])
        run(["sw_vers"])
        grab("setmode", "1x")
        self.have_chrome = os.path.exists(self.chrome)
        if not self.have_chrome:
            note("这台机器没有 Chrome：带代码的网页也用 Safari，模拟 2x 的网页场景做不了")
        # Terminal 的默认字号（模拟 2x 时要放大），读不到就按 11
        code, out = run(["osascript", "-e", 'tell application "Terminal" to get font size of default settings'],
                        timeout=30)
        m = re.search(r"^\s*(\d+)\s*$", out, re.M)
        self.term_font = int(m.group(1)) if code == 0 and m else None
        self.term_font_now = self.term_font
        if self.term_font is None:
            note("读不到 Terminal 的字号（osascript 不通）：模拟 2x 的终端场景做不了")
        run(["pkill", "-x", "Terminal"])

    def scales(self):
        return [Sim("1x", 1.0, True), Sim("2x", 2.0, True)]

    def enter_scale(self, sim):
        if sim.label == "1x":
            grab("setmode", "1x")
            return sim
        code, _ = grab("setmode", "2x")
        time.sleep(3)
        _, _, scale, _ = screen()
        if code == 0 and abs(scale - 2.0) < 0.01:
            return sim
        grab("setmode", "1x")
        note("这台机器没有 HiDPI 显示模式（或者换不过去）：2x 用模拟的。浏览器强制 2 倍设备缩放（和真 Retina 上的"
             "排版、光栅化倍率相同），终端把字号加倍（字形的像素大小相同）；差别：系统的字体平滑在 1x 屏和 Retina 屏上"
             "参数不同（1x 上笔画会被加粗一点），窗口边框、标题栏、菜单栏仍是 1x")
        return Sim("2x", 2.0, False)

    def points(self):
        w, h, scale, _ = screen()
        return int(w / scale), int(h / scale)

    def term(self, sim, title, go, script_args, rows, cols):
        if sim.app != 1.0 and self.term_font is None:
            return False
        want = round((self.term_font or 0) * sim.app)
        if self.term_font is not None and want != self.term_font_now:
            # 改默认配置的字号。osascript 会把 Terminal 叫起来并开一个默认窗口，顺手关掉，画面里只留场景的窗口。
            run(["osascript", "-e", 'tell application "Terminal" to set font size of default settings to %d' % want,
                 "-e", 'tell application "Terminal" to close every window'], timeout=30)
            self.term_font_now = want
        cmd = os.path.join(WORK, "term.command")
        with open(cmd, "w") as f:
            f.write("#!/bin/bash\nexec '%s' %s\n"
                    % (PY, " ".join("'%s'" % a for a in script_args + self.term_cfg(title, go, rows, cols))))
        os.chmod(cmd, 0o755)
        self.term_used = "Terminal.app"
        run(["open", "-a", "Terminal", cmd])
        return True

    def browser(self, sim, page, start_ms, geom):
        x, y, w, h = geom
        url = self.page_url(page, start_ms)
        # 中文页用 Safari，带代码的页用 Chrome（两个引擎都采到）；模拟 2x 只有 Chrome 能强制设备缩放。
        use_chrome = self.have_chrome and (page == "code" or sim.app != 1.0)
        if sim.app != 1.0 and not self.have_chrome:
            return False
        if use_chrome:
            prof = os.path.join(WORK, "chrome-prof")
            shutil.rmtree(prof, ignore_errors=True)
            a = [self.chrome, "--no-first-run", "--no-default-browser-check", "--user-data-dir=" + prof,
                 "--window-position=%d,%d" % (x, y), "--window-size=%d,%d" % (w, h)]
            if sim.app != 1.0:
                a.append("--force-device-scale-factor=%g" % sim.app)
            self.procs.append(spawn(a + [url]))
            self.browser_used = "Chrome"
            self.front_app = "Google Chrome"
        else:
            run(["open", "-a", "Safari", url])
            # 窗口大小只能靠 osascript 设；不通就用 Safari 自己的默认大小（实际大小看预览图）。
            time.sleep(3)
            run(["osascript", "-e", 'tell application "Safari" to set bounds of front window to {%d, %d, %d, %d}'
                 % (x, y, x + w, y + h)], timeout=20)
            self.browser_used = "Safari"
            self.front_app = "Safari"
        return True

    def front(self, what):
        run(["open", "-a", "Terminal" if what == "term" else self.front_app])

    def cleanup(self):
        super().cleanup()
        for name in ("Terminal", "Safari", "Google Chrome"):
            run(["pkill", "-x", name])


class Win(Base):
    edge_paths = [r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
                  r"C:\Program Files\Microsoft\Edge\Application\msedge.exe"]

    def prepare(self):
        grab("setmode", "1x")
        time.sleep(2)
        _, _, _, out = screen()
        if "类型 2" not in out or "字体平滑：开" not in out:
            # 桌面版 Windows 默认开着 ClearType；服务器版镜像可能关着，打开它和用户的电脑一致。
            note("这台机器的 ClearType 原本没开（服务器镜像的默认值），采集前打开了")
            grab("cleartype-on")
        self.edge = next((p for p in self.edge_paths if os.path.exists(p)), None)
        if not self.edge:
            raise SystemExit("找不到 Edge")
        found = glob.glob(os.path.join(args.wt_dir, "**", "WindowsTerminal.exe"), recursive=True) if args.wt_dir else []
        self.wt = found[0] if found else None
        if self.wt:
            # 便携模式：设置放在程序旁边的 settings 目录里，不碰系统里装的那份。只写字号，其余都是默认值。
            self.wt_home = os.path.dirname(self.wt)
            open(os.path.join(self.wt_home, ".portable"), "w").close()
            os.makedirs(os.path.join(self.wt_home, "settings"), exist_ok=True)
        else:
            note("没有 Windows Terminal（下载失败）：终端场景用系统自带的控制台窗口（conhost）")

    def scales(self):
        return [Sim("100", 1.0, True), Sim("150", 1.5, True)]

    def enter_scale(self, sim):
        pct = int(sim.label)
        grab("dpi", pct)
        time.sleep(3)
        _, _, scale, _ = screen()
        if abs(scale * 100 - pct) < 1:
            return sim
        grab("dpi", 100)
        note("系统缩放改不到 %d%%（实际 %.0f%%）：用模拟的。Edge 强制 %.2f 倍设备缩放，终端字号乘 %.2f；"
             "差别：窗口边框、标题栏、任务栏仍是 100%%" % (pct, scale * 100, sim.factor, sim.factor))
        return Sim(sim.label, sim.factor, False)

    def term(self, sim, title, go, script_args, rows, cols):
        script_args = script_args + self.term_cfg(title, go, rows, cols)
        if self.wt:
            with open(os.path.join(self.wt_home, "settings", "settings.json"), "w") as f:
                json.dump({"initialCols": cols, "initialRows": rows, "initialPosition": "40,40",
                           "profiles": {"defaults": {"font": {"size": round(12 * sim.app)}}}}, f)
            self.procs.append(spawn([self.wt, PY] + script_args))
            for _ in range(20):
                time.sleep(0.5)
                if title in grab("win-list")[1]:
                    self.term_used = "Windows Terminal"
                    return True
            note("Windows Terminal 起不来（10 秒内没有出现窗口）：改用 conhost")
            run(["taskkill", "/F", "/T", "/IM", "WindowsTerminal.exe"])
            self.wt = None
        if sim.app != 1.0:
            return False
        self.procs.append(spawn(["conhost.exe", PY] + script_args))
        self.term_used = "conhost"
        return True

    def browser(self, sim, page, start_ms, geom):
        x, y, w, h = geom
        prof = os.path.join(WORK, "edge-prof")
        shutil.rmtree(prof, ignore_errors=True)
        a = [self.edge, "--no-first-run", "--no-default-browser-check", "--hide-crash-restore-bubble",
             "--user-data-dir=" + prof, "--window-position=%d,%d" % (x, y), "--window-size=%d,%d" % (w, h)]
        if sim.app != 1.0:
            a.append("--force-device-scale-factor=%g" % sim.app)
        self.procs.append(spawn(a + [self.page_url(page, start_ms)]))
        self.browser_used = "Edge"
        return True

    def front(self, what):
        grab("win-top", "folio-term" if what == "term" else self.browser_title[what])

    def cleanup(self):
        super().cleanup()
        # 不按名字杀 conhost.exe：CI 自己的命令行窗口也是它。我们开的那个在 super().cleanup() 里已经杀了。
        for name in ("msedge.exe", "WindowsTerminal.exe", "OpenConsole.exe"):
            run(["taskkill", "/F", "/T", "/IM", name])


# ───────────────────────────── 场景 ─────────────────────────────

SYS = {"mac": Mac, "win": Win, "linux": Linux}[OS]()
SCENES = ["static_web", "static_term", "term_agent", "term_scroll", "web_cjk", "web_code", "switch"]
SETTLE = 9.0  # 开了应用以后等多久再录（浏览器首次启动、页面加载）


def layout(sim):
    """按现在的屏幕算终端的行列数和浏览器窗口（逻辑像素）。"""
    w, h, scale, _ = screen()
    lw, lh = w / scale / sim.app, h / scale / sim.app  # 应用眼里的可用宽高（已经扣掉模拟放大的倍数）
    cols = int(max(60, min(150, lw / 8.5 - 6)))
    rows = int(max(20, min(45, lh / 19 - 5)))
    # 浏览器的窗口位置和大小按它自己的逻辑像素给（强制设备缩放时也是）
    bw, bh = int(min(1500, lw - 80)), int(min(1000, lh - 100))
    return rows, cols, (40, 40, bw, bh)


def one(sim, name):
    rows, cols, geom = layout(sim)
    go = os.path.join(WORK, "go")
    if os.path.exists(go):
        os.remove(go)
    seconds = 5.0 if name.startswith("static") else args.seconds
    start_ms = int((time.time() + SETTLE + 1.0) * 1000)
    if name.startswith("static"):
        start_ms += 3600 * 1000  # 静止场景：网页不滚
    src = os.path.join(ROOT, "crates", "term", "src")
    ok = True
    if name in ("term_agent", "switch"):
        ok = SYS.term(sim, "folio-term", go, [os.path.join(HERE, "agent_stream.py"),
                      os.path.join(src, "engine.rs" if name == "term_agent" else "emu.rs"), "60"], rows, cols)
    elif name in ("term_scroll", "static_term"):
        ok = SYS.term(sim, "folio-term", go, [os.path.join(HERE, "pager.py"),
                      os.path.join(WORK, "pager.ansi"), "0" if name == "static_term" else "60"], rows, cols)
    if ok is not False and name in ("web_cjk", "web_code", "switch", "static_web"):
        if name == "switch":
            time.sleep(2)
            geom = (geom[0] + 120, geom[1] + 60, geom[2] - 120, geom[3] - 60)
        ok = SYS.browser(sim, "code" if name in ("web_code", "static_web") else "cjk", start_ms, geom)
    if ok is False:
        note("%s_%s：这台机器上摆不出来，跳过" % (name, sim.tag))
        SYS.cleanup()
        return
    time.sleep(max(0.0, start_ms / 1000.0 - 1.0 - time.time()) if not name.startswith("static") else SETTLE)
    base = os.path.join(OUT, "%s_%s_%s" % (OS, name, sim.tag))
    rec = subprocess.Popen([GRAB, "record", "--seconds", str(seconds), "--fps", "30", "--out", base + ".fgr"],
                           stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    time.sleep(1.0)
    open(go, "w").close()
    if name == "switch":
        # 每隔几秒换一个窗口到最前；终端在出字，网页在滚
        for what, wait in [("term", 3.0), ("cjk", 3.5), ("term", 2.5), ("cjk", 3.0), ("term", 2.5)]:
            time.sleep(wait)
            SYS.front(what)
    try:
        out = rec.communicate(timeout=seconds + 60)[0].decode("utf-8", "replace")
    except subprocess.TimeoutExpired:
        rec.kill()
        out = "录制超时"
    for l in out.strip().splitlines():
        log("  录制 |", l)
    SYS.cleanup()
    entry = {"name": os.path.basename(base), "scene": name, "scale": sim.label, "scale_real": sim.real,
             "terminal": SYS.term_used if "term" in name or name == "switch" else "",
             "browser": SYS.browser_used if "web" in name or name == "switch" else "",
             "record_exit": rec.returncode, "record_log": out.strip().splitlines()}
    if os.path.exists(base + ".fgr"):
        _, packed = grab("pack", base + ".fgr", base + ".fgp", 19, timeout=900)
        _, info = grab("info", base + ".fgp")
        entry["info"] = info.strip()
        m = re.search(r"ticks=(\d+)", info)
        if m and grab("frame", base + ".fgp", int(m.group(1)) // 2, base + ".bmp")[0] == 0:
            bmp_to_png(base + ".bmp", base + ".png")
            os.remove(base + ".bmp")
        if os.path.exists(base + ".fgp"):
            os.remove(base + ".fgr")
            entry["bytes"] = os.path.getsize(base + ".fgp")
    META["scenes"].append(entry)
    with open(os.path.join(OUT, "meta.json"), "w", encoding="utf-8") as f:
        json.dump(META, f, ensure_ascii=False, indent=1)
    time.sleep(2)


def main():
    log("== 环境", platform.platform(), sys.version.split()[0])
    env = dict(os.environ, FOLIO_FONTS="" if OS == "linux" else "system")
    subprocess.run([PY, os.path.join(HERE, "gen_pages.py"), ROOT, "", PAGES], check=True, env=env)
    # 翻页场景的内容：一份真实源码，带语法高亮的颜色（和 bat、git diff 这类带颜色的输出相当）
    from pygments import highlight
    from pygments.formatters import Terminal256Formatter
    from pygments.lexers import RustLexer
    code = open(os.path.join(ROOT, "crates", "term", "src", "pty.rs"), encoding="utf-8").read()
    with open(os.path.join(WORK, "pager.ansi"), "w", encoding="utf-8") as f:
        f.write(highlight(code, RustLexer(), Terminal256Formatter(style="monokai")).expandtabs(4))
    SYS.prepare()
    META["env_before"] = screen()[3].splitlines()
    only = [s for s in args.only.split(",") if s]
    want = [s for s in args.scales.split(",") if s]
    for sim in SYS.scales():
        if want and sim.label not in want:
            continue
        sim = SYS.enter_scale(sim)
        w, h, scale, out = screen()
        log("== 缩放", sim.tag, "屏幕", w, h, scale)
        META.setdefault("scales", []).append({"label": sim.label, "real": sim.real, "screen": [w, h], "scale": scale,
                                              "env": out.splitlines()})
        for name in SCENES:
            if only and name not in only:
                continue
            log("== 场景", name, sim.tag)
            try:
                one(sim, name)
            except Exception as e:  # 一个场景出错不影响其他场景，原因记下来
                note("%s_%s 出错：%r" % (name, sim.tag, e))
                SYS.cleanup()
    with open(os.path.join(OUT, "meta.json"), "w", encoding="utf-8") as f:
        json.dump(META, f, ensure_ascii=False, indent=1)
    shutil.rmtree(WORK, ignore_errors=True)
    done = [s for s in META["scenes"] if s.get("bytes")]
    log("== 完成：%d 个场景，共 %.1f MB" % (len(done), sum(s["bytes"] for s in done) / 1e6))
    if not done:
        raise SystemExit("一个场景都没有采到")


main()
