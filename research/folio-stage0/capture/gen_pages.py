#!/usr/bin/env python3
"""把仓库里的真实文档和源码转成本地网页，给 chromium 场景用。

- cjk.html：中文文档（K-pipeline.md，带表格）加一张真实截图；
- code.html：英文正文（LICENSE、THIRD_PARTY_NOTICES）、一张照片、语法高亮的真实 Rust 源码；
- video.html：一段正文加两段循环播放的视频（对照组）。
用法：gen_pages.py 仓库根目录 素材目录 输出目录
素材目录可以给空字符串（CI 上没有照片和视频素材）：这时 code.html 不带照片，不生成 video.html。
环境变量 FOLIO_FONTS=system 时用系统默认字体（Mac、Windows 语料）；不设时是 Linux 语料用的 DejaVu/Noto。

页面带一段自动滚动的脚本，只有旁边的 auto.js 里写了 window.FOLIO_AUTO=开始时刻（毫秒时间戳），
或者地址里带 #auto=开始时刻 才启动（没有 auto.js 时什么都不做）：CI 上不注入键鼠，
用它代替 scenes.sh 里的滚轮。节奏照抄 read_page：滚几格、停下读、翻页、往回滚。
"""
import html, os, shutil, sys
import markdown
from pygments import highlight
from pygments.formatters import HtmlFormatter
from pygments.lexers import RustLexer

root, assets, out = sys.argv[1], sys.argv[2], sys.argv[3]
os.makedirs(out, exist_ok=True)
fmt = HtmlFormatter(style="default")
if os.environ.get("FOLIO_FONTS") == "system":
    # 各系统界面和网页最常见的默认字体：macOS 是 SF/苹方，Windows 是 Segoe UI/微软雅黑。
    SANS = "system-ui,-apple-system,'Segoe UI','PingFang SC','Microsoft YaHei',sans-serif"
    MONO = "ui-monospace,'SF Mono',Menlo,Consolas,monospace"
else:
    SANS = "'DejaVu Sans','Noto Sans CJK SC',sans-serif"
    MONO = "'DejaVu Sans Mono',monospace"
CSS = """
body{font-family:SANS;font-size:15px;line-height:1.6;color:#1f2328;
     max-width:980px;margin:0 auto;padding:24px 32px;background:#fff}
h1,h2,h3{border-bottom:1px solid #d1d9e0;padding-bottom:.3em}
code,pre{font-family:MONO;font-size:13px}
pre,.highlight{background:#f6f8fa;padding:12px 16px;border-radius:6px;overflow:auto}
code{background:#eff1f3;padding:.1em .3em;border-radius:4px}
pre code{background:none;padding:0}
table{border-collapse:collapse;margin:12px 0}
td,th{border:1px solid #d1d9e0;padding:6px 12px}
tr:nth-child(2n){background:#f6f8fa}
img,video{max-width:100%;margin:12px 0}
a{color:#0969da}
blockquote{border-left:4px solid #d1d9e0;margin:0;padding:0 1em;color:#59636e}
""".replace("SANS", SANS).replace("MONO", MONO) + fmt.get_style_defs(".highlight")

# 自动滚动。每一步：[格数（负数往回），每格间隔毫秒，滚完停多久毫秒]；格数写 "page" 是翻一页。
# 一格 100 CSS 像素；用浏览器自带的平滑滚动（和真实滚轮走同一套合成路径），自己记目标位置，
# 连续几格时不会因为上一格还没滚完而少滚。
AUTO = """<script src="auto.js"></script><script>(function(){
var m=/auto=(\\d+)/.exec(location.hash), at=window.FOLIO_AUTO||(m&&+m[1]); if(!at) return;
var plan=[[3,80,2200],[6,60,2500],["page",0,2500],[10,50,2500],[-5,70,2000],[8,60,2500],["page",0,2500],[4,100,2000],[-12,50,3000]];
var target=0, i=0;
function by(d){ target=Math.max(0,target+d); window.scrollTo({top:target,behavior:"smooth"}); }
function step(){
  if(i>=plan.length) return;
  var s=plan[i++];
  if(s[0]==="page"){ by(Math.round(innerHeight*0.875)); setTimeout(step,s[2]); return; }
  var n=Math.abs(s[0]), d=s[0]>0?100:-100, k=0;
  (function notch(){ by(d); if(++k<n) setTimeout(notch,s[1]); else setTimeout(step,s[2]); })();
}
setTimeout(function(){ target=window.scrollY; step(); }, Math.max(0,at-Date.now()));
})();</script>"""


def page(name, title, body):
    with open(os.path.join(out, name), "w", encoding="utf-8") as f:
        f.write(f"<!doctype html><html><head><meta charset='utf-8'><title>{html.escape(title)}</title>"
                f"<style>{CSS}</style></head><body>{body}{AUTO}</body></html>")


def md(path):
    text = open(os.path.join(root, path), encoding="utf-8").read()
    return markdown.markdown(text, extensions=["tables", "fenced_code"])


for a in os.listdir(assets) if assets else []:
    shutil.copy(os.path.join(assets, a), out)
shutil.copy(os.path.join(root, "docs/console.png"), out)

page("cjk.html", "K-pipeline", md("docs/research/K-pipeline.md").replace(
    "</h1>", "</h1><img src='console.png'>", 1) + md("docs/research/A-transport.md"))

body = "<h1>PeerDesk terminal crate</h1><pre>" + html.escape(
    "".join(open(os.path.join(root, "LICENSE"), encoding="utf-8").readlines()[:60])) + "</pre>"
body += ("<img src='photo.png'>" if os.path.exists(os.path.join(out, "photo.png")) else "") + md("THIRD_PARTY_NOTICES.md")
src_dir = os.path.join(root, "crates/term/src")
for fn in sorted(os.listdir(src_dir))[:4]:
    code = open(os.path.join(src_dir, fn), encoding="utf-8").read()
    body += f"<h2>{fn}</h2>" + highlight(code, RustLexer(), fmt)
page("code.html", "term crate", body)

if os.path.exists(os.path.join(out, "Jellyfish_720_10s_5MB.webm")):
  page("video.html", "video", md("README.md")[:3000]
       + "<h2>Jellyfish</h2><video src='Jellyfish_720_10s_5MB.webm' autoplay loop muted></video>"
       + "<h2>Big Buck Bunny</h2><video src='Big_Buck_Bunny_720_10s_5MB.webm' autoplay loop muted></video>")
