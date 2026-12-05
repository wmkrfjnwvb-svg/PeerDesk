#!/usr/bin/env python3
"""把 out/ 里的逐帧 CSV 和对手结果汇总成 Markdown 表（写到标准输出）。

所有数字都直接来自 CSV 求和；除“理想比特数”是按 src/analyze.rs 文件头的模型算的以外，没有推算。
"""
import csv, glob, json, os, subprocess

HERE = os.path.dirname(os.path.abspath(__file__))
FPS = 30.0
ORDER = ["term_build_1x", "term_agent_1x", "term_agent_2x", "term_scroll_1x", "term_scroll_2x", "term_typing_1x",
         "web_code_1x", "web_code_2x", "web_cjk_1x", "web_cjk_2x", "switch_1x", "photo_1x", "video_1x"]
NUM = ["changed", "ty_flat", "ty_text", "ty_img", "cp", "ch", "fill", "ghit", "gnew", "other",
       "bits_copy", "bits_fill", "bits_ghit", "bits_gnew", "bits_other", "blobs", "blobs_new", "line", "bits_line"]


def load(scene):
    p = os.path.join(HERE, "out", scene + ".csv")
    if not os.path.exists(p):
        return None
    return [{k: float(v) for k, v in r.items()} for r in csv.DictReader(open(p))]


def pct(a, b):
    return "—" if b == 0 else f"{100 * a / b:.1f}%"


def table(head, rows):
    print("| " + " | ".join(head) + " |")
    print("|" + "---|" * len(head))
    for r in rows:
        print("| " + " | ".join(str(x) for x in r) + " |")
    print()


data = {s: load(s) for s in ORDER}
data = {s: d for s, d in data.items() if d}

print("### 语料\n")
rows = []
for f in sorted(glob.glob(os.path.join(HERE, "corpus", "*.mkv"))):
    n = os.path.basename(f)[:-4]
    info = subprocess.run(["ffprobe", "-v", "error", "-count_packets", "-select_streams", "v", "-show_entries",
                           "stream=width,height,nb_read_packets", "-of", "csv=p=0", f],
                          capture_output=True, text=True).stdout.strip().split(",")
    rows.append([n, f"{info[0]}×{info[1]}", info[2], f"{int(info[2]) / FPS:.1f}", f"{os.path.getsize(f) / 1e6:.1f}"])
table(["场景", "分辨率", "帧数", "时长 s", "无损文件 MB"], rows)

print("### 文字类占比（变化像素按所在 16×16 格子的内容类型分；不含第 0 帧）\n")
rows = []
for s, d in data.items():
    b = d[1:]
    S = {k: sum(r[k] for r in b) for k in NUM}
    chf = [r for r in b if r["changed"] > 0]
    textf = [r for r in chf if r["ty_img"] < 0.1 * r["changed"]]
    rows.append([s, len(chf), f"{S['changed'] / 1e6:.1f}", pct(S["ty_text"], S["changed"]), pct(S["ty_flat"], S["changed"]),
                 pct(S["ty_img"], S["changed"]), pct(S["ty_text"] + S["ty_flat"], S["changed"]), pct(len(textf), len(chf))])
table(["场景", "变化帧数", "变化像素 M", "文字/线条", "纯色", "图像", "文字+纯色", "文字帧占变化帧"], rows)

print("### 0c 精确重复（变化像素能被什么精确解释；不含第 0 帧）\n")
rows = []
for s, d in data.items():
    S = {k: sum(r[k] for r in d[1:]) for k in NUM}
    c = S["changed"]
    exact = S["cp"] + S["ch"] + S["fill"] + S["ghit"]
    rows.append([s, pct(S["cp"], c), pct(S["ch"], c), pct(S["fill"], c), pct(S["ghit"], c), pct(S["gnew"], c),
                 pct(S["line"], c), pct(S["other"], c), pct(exact, c)])
table(["场景", "上一帧拷贝", "历史拷贝", "底色填充", "字形块命中", "字形块新增", "线条", "其他", "合计（拷贝+填充+命中）"], rows)

print("### 0d 字形块字典（块 = 墨迹连通块，含颜色）\n")
rows = []
for s, d in data.items():
    n = len(d)
    def at(sec):
        i = int(sec * FPS)
        return int(d[i]["dict"]) if i < n else "—"
    b = d[1:]
    refs, new = sum(r["blobs"] for r in b), sum(r["blobs_new"] for r in b)
    late = d[2 * n // 3:]
    lrefs, lnew = sum(r["blobs"] for r in late), sum(r["blobs_new"] for r in late)
    rows.append([s, int(d[0]["dict"]), at(10), at(20), at(30), at(45), at(60), int(d[-1]["dict"]),
                 int(refs), pct(refs - new, refs), pct(lrefs - lnew, lrefs)])
table(["场景", "第 0 帧", "10 s", "20 s", "30 s", "45 s", "60 s", "结束", "引用次数", "命中率（全程）", "命中率（后 1/3）"], rows)

print("### 0e 理想比特数（模型见 src/analyze.rs 文件头；不是码流）\n")
rows = []
ideal = {}
for s, d in data.items():
    b = d[1:]
    dur = len(d) / FPS
    S = {k: sum(r[k] for r in b) for k in NUM}
    tot = sum(S[k] for k in NUM if k.startswith("bits_"))
    f0 = sum(d[0][k] for k in NUM if k.startswith("bits_")) / 8
    ideal[s] = (tot / dur / 1000, f0)
    rows.append([s, f"{S['bits_copy'] / dur / 1000:.1f}", f"{S['bits_fill'] / dur / 1000:.1f}",
                 f"{S['bits_ghit'] / dur / 1000:.1f}", f"{S['bits_gnew'] / dur / 1000:.1f}",
                 f"{S['bits_line'] / dur / 1000:.1f}",
                 f"{S['bits_other'] / dur / 1000:.1f}", f"{tot / dur / 1000:.1f}", f"{f0 / 1000:.1f}"])
table(["场景", "拷贝 kbps", "填充 kbps", "字形命中 kbps", "字形新增 kbps", "线条 kbps", "其他 kbps", "合计 kbps", "第 0 帧 KB"], rows)

cells = {s: load("cell_" + s) for s in ORDER}
cells = {s: d for s, d in cells.items() if d}
if cells:
    print("### 终端场景：连通块 对比 按字符格切开（核实命中率低的原因）\n")
    rows = []
    for s, d in cells.items():
        def stat(dd):
            b = dd[1:]
            refs, new = sum(r["blobs"] for r in b), sum(r["blobs_new"] for r in b)
            tot = sum(sum(r[k] for r in b) for k in NUM if k.startswith("bits_")) / (len(dd) / FPS) / 1000
            g = sum(r["bits_ghit"] + r["bits_gnew"] for r in b) / (len(dd) / FPS) / 1000
            return int(dd[-1]["dict"]), int(refs), pct(refs - new, refs), f"{g:.1f}", f"{tot:.1f}"
        rows.append([s, *stat(data[s]), *stat(d)])
    table(["场景", "连通块：字典", "引用", "命中率", "字形 kbps", "合计 kbps",
           "按格：字典", "引用", "命中率", "字形 kbps", "合计 kbps"], rows)

# ---- Folio 的三个口径 ----
# A：逐帧分析，全部无损（滚动时露出的半个字按新像素计费，偏高）。
# A'：A 里“其他”（照片）换成 JPEG 代理的实际字节（lossy.json）。
# B：只分析停住的状态的合计 + 逐帧分析里的拷贝代价（露出的字能和字典匹配时的估计，偏低）；
#    照片同样换成有损：停住口径没有另存格子，按逐帧口径的“JPEG 字节 / 无损字节”比例折算（这一项是推算）。
lossy = {}
lp = os.path.join(HERE, "out", "lossy.json")
if os.path.exists(lp):
    lossy = json.load(open(lp))
settled = {s: load("settled_" + s) for s in ORDER}
settled = {s: d for s, d in settled.items() if d}


def kb(d, key=None):
    b = d[1:]
    ks = [key] if key else [k for k in NUM if k.startswith("bits_")]
    return sum(r[k] for r in b for k in ks) / (len(d) / FPS) / 1000


folio = {}
print("### Folio 理想码率的三个口径（kbps，不含第 0 帧）\n")
rows = []
for s, d in data.items():
    A = kb(d)
    other = kb(d, "bits_other")
    ratio = None
    A2 = A
    if s in lossy and lossy[s]["rest"]["jpeg"] and other > 0:
        j = lossy[s]["rest"]["jpeg"] * 8 / (len(d) / FPS) / 1000
        ratio = j / other
        A2 = A - other + j
    B = None
    hit = "—"
    if s in settled:
        sd = settled[s]
        so = kb(sd, "bits_other")
        B = kb(sd) - so + (so * ratio if ratio else so) + kb(d, "bits_copy")
        refs, new = sum(r["blobs"] for r in sd[1:]), sum(r["blobs_new"] for r in sd[1:])
        hit = f"{pct(refs - new, refs)}（{int(refs)} 次，字典 {int(sd[-1]['dict'])}）"
    folio[s] = (A, A2, B)
    rows.append([s, f"{A:.1f}", f"{A2:.1f}" if ratio else "同 A", f"{B:.1f}" if B is not None else "—", hit])
table(["场景", "A 逐帧全无损", "A' 照片改有损（JPEG 代理）", "B 停住口径 + 逐帧拷贝", "停住口径的字形块命中率"], rows)

res = os.path.join(HERE, "out", "compete.jsonl")
if os.path.exists(res):
    R = {}
    for l in open(res):
        r = json.loads(l)
        R.setdefault((r["scene"], r["codec"]), []).append(r)
    print("### 和对手的比特对照（对手取满足“90% 的停下事件文字亮度 PSNR ≥ 45 dB”的最大 CRF；码率不含第 0 帧）\n")
    print("倍数 = 对手码率 ÷ Folio 码率，括号里依次是对 A' 和对 B。\n")
    rows = []
    for s in data:
        A, A2, B = folio[s]
        row = [s, f"{A2:.1f}", f"{B:.1f}" if B is not None else "—", f"{ideal[s][1] / 1000:.0f}"]
        for c in ["x264", "x265", "svtav1"]:
            rs = R.get((s, c), [])
            ok = [r for r in rs if r["passed"]]
            if not rs:
                row += ["未跑"]
            elif not ok:
                lo = min(rs, key=lambda r: r["crf"])
                why = "无停下事件" if lo["stops"] == 0 else f"CRF {lo['crf']} 仍不过（{lo['stops_ok']}/{lo['stops']}）"
                k = (lo["bytes"] - lo["first"]) * 8 / (lo["frames"] / FPS) / 1000
                row += [f"> {k:.0f}（{why}）"]
            else:
                b = max(ok, key=lambda r: r["crf"])
                k = (b["bytes"] - b["first"]) * 8 / (b["frames"] / FPS) / 1000
                mult = f"{k / A2:.1f}×" + (f" / {k / B:.1f}×" if B else "")
                row += [f"{k:.0f}（CRF {b['crf']}，首帧 {b['first'] / 1000:.0f} KB）{mult}"]
        rows.append(row)
    table(["场景", "Folio A' kbps", "Folio B kbps", "Folio 第 0 帧 KB", "x264", "x265", "SVT-AV1"], rows)
    print("### 对手各档位明细\n")
    rows = []
    for (s, c), rs in sorted(R.items()):
        for r in sorted(rs, key=lambda r: r["crf"]):
            kb = (r["bytes"] - r["first"]) * 8 / (r["frames"] / FPS) / 1000
            rows.append([s, c, r["crf"], f"{kb:.0f}", f"{r['first'] / 1000:.0f}", f"{r['stops_ok']}/{r['stops']}",
                         r["stop_p10"], r["stop_med"], r["moving_med"], "过" if r["passed"] else "不过"])
    table(["场景", "编码器", "CRF", "kbps", "首帧 KB", "达标停下数", "停下 PSNR 10 分位", "中位", "运动中 PSNR 中位", "结论"], rows)
