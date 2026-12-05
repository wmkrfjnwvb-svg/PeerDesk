#!/usr/bin/env python3
"""把仓库里的真实文档和源码转成本地网页，给 chromium 场景用。

- cjk.html：中文文档（K-pipeline.md，带表格）加一张真实截图；
- code.html：英文正文（LICENSE、THIRD_PARTY_NOTICES）、一张照片、语法高亮的真实 Rust 源码；
- video.html：一段正文加两段循环播放的视频（对照组）。
用法：gen_pages.py 仓库根目录 素材目录 输出目录
"""
import html, os, shutil, sys
import markdown
from pygments import highlight
from pygments.formatters import HtmlFormatter
from pygments.lexers import RustLexer

root, assets, out = sys.argv[1], sys.argv[2], sys.argv[3]
os.makedirs(out, exist_ok=True)
fmt = HtmlFormatter(style="default")
CSS = """
body{font-family:'DejaVu Sans','Noto Sans CJK SC',sans-serif;font-size:15px;line-height:1.6;color:#1f2328;
     max-width:980px;margin:0 auto;padding:24px 32px;background:#fff}
h1,h2,h3{border-bottom:1px solid #d1d9e0;padding-bottom:.3em}
code,pre{font-family:'DejaVu Sans Mono',monospace;font-size:13px}
pre,.highlight{background:#f6f8fa;padding:12px 16px;border-radius:6px;overflow:auto}
code{background:#eff1f3;padding:.1em .3em;border-radius:4px}
pre code{background:none;padding:0}
table{border-collapse:collapse;margin:12px 0}
td,th{border:1px solid #d1d9e0;padding:6px 12px}
tr:nth-child(2n){background:#f6f8fa}
img,video{max-width:100%;margin:12px 0}
a{color:#0969da}
blockquote{border-left:4px solid #d1d9e0;margin:0;padding:0 1em;color:#59636e}
""" + fmt.get_style_defs(".highlight")


def page(name, title, body):
    with open(os.path.join(out, name), "w", encoding="utf-8") as f:
        f.write(f"<!doctype html><html><head><meta charset='utf-8'><title>{html.escape(title)}</title>"
                f"<style>{CSS}</style></head><body>{body}</body></html>")


def md(path):
    text = open(os.path.join(root, path), encoding="utf-8").read()
    return markdown.markdown(text, extensions=["tables", "fenced_code"])


for a in os.listdir(assets):
    shutil.copy(os.path.join(assets, a), out)
shutil.copy(os.path.join(root, "docs/console.png"), out)

page("cjk.html", "K-pipeline", md("docs/research/K-pipeline.md").replace(
    "</h1>", "</h1><img src='console.png'>", 1) + md("docs/research/A-transport.md"))

body = "<h1>PeerDesk terminal crate</h1><pre>" + html.escape(
    "".join(open(os.path.join(root, "LICENSE"), encoding="utf-8").readlines()[:60])) + "</pre>"
body += "<img src='photo.png'>" + md("THIRD_PARTY_NOTICES.md")
src_dir = os.path.join(root, "crates/term/src")
for fn in sorted(os.listdir(src_dir))[:4]:
    code = open(os.path.join(src_dir, fn), encoding="utf-8").read()
    body += f"<h2>{fn}</h2>" + highlight(code, RustLexer(), fmt)
page("code.html", "term crate", body)

page("video.html", "video", md("README.md")[:3000]
     + "<h2>Jellyfish</h2><video src='Jellyfish_720_10s_5MB.webm' autoplay loop muted></video>"
     + "<h2>Big Buck Bunny</h2><video src='Big_Buck_Bunny_720_10s_5MB.webm' autoplay loop muted></video>")
