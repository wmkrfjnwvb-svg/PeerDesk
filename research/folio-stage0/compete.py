#!/usr/bin/env python3
"""对手编码器的码率：找出“停下 0.5 秒时文字区域亮度 PSNR ≥ 45 dB”所需的最低码率。

做法：每个编码器在固定的 CRF 档位上二分，找满足条件的最大 CRF（码率最低）。
条件：一个场景里 ≥ 90% 的“停下”事件，文字格子的亮度 PSNR ≥ 45 dB（定义见 src/psnr.rs）。
用 CRF 而不是固定码率：没有码控的浪费，这对对手有利。
对手没有“停下后补清晰”这一步（ffmpeg 里做不出来），所以它运动时也按同一画质编，这对对手不利；报告里写明。
所有编码器：4:2:0、无 B 帧、无限长 GOP、低延迟、2 线程、实时档预设。
结果逐行追加到 out/compete.jsonl，已有的不重跑。
用法：compete.py 场景名...
"""
import json, os, subprocess, sys, time

HERE = os.path.dirname(os.path.abspath(__file__))
OUT = os.path.join(HERE, "out")
BIN = os.path.join(HERE, "target/release/folio-stage0")
W, H = 1920, 1080
CODECS = {
    "x264": (lambda q: ["-c:v", "libx264", "-preset", "veryfast", "-tune", "zerolatency", "-bf", "0",
                        "-g", "100000", "-crf", str(q), "-threads", "2"], [8, 12, 16, 20, 24, 28, 32, 36]),
    "x265": (lambda q: ["-c:v", "libx265", "-preset", "superfast", "-tune", "zerolatency", "-x265-params",
                        f"bframes=0:keyint=-1:crf={q}:pools=2:frame-threads=1:log-level=error"],
             [8, 12, 16, 20, 24, 28, 32, 36]),
    "svtav1": (lambda q: ["-c:v", "libsvtav1", "-preset", "10", "-crf", str(q), "-g", "100000", "-svtav1-params",
                          "scm=1:pred-struct=1:lp=2"], [8, 14, 20, 26, 32, 38, 44, 50]),
}
THRESH, NEED = 45.0, 0.90
RES = os.path.join(OUT, "compete.jsonl")


def done():
    d = {}
    if os.path.exists(RES):
        for l in open(RES):
            r = json.loads(l)
            d[(r["scene"], r["codec"], r["crf"])] = r
    return d


_FRAMES = {}


def src_frames(src):
    if src not in _FRAMES:
        out = subprocess.run(["ffprobe", "-v", "error", "-count_packets", "-select_streams", "v", "-show_entries",
                              "stream=nb_read_packets", "-of", "csv=p=0", src], capture_output=True, text=True).stdout
        _FRAMES[src] = int(out.strip().strip(","))
    return _FRAMES[src]


def run_one(scene, codec, crf):
    src = os.path.join(HERE, "corpus", scene + ".mkv")
    os.makedirs(os.path.join(OUT, ".enc"), exist_ok=True)
    enc = os.path.join(OUT, ".enc", f"{scene}_{codec}_{crf}.mkv")
    t0 = time.time()
    subprocess.run(["ffmpeg", "-hide_banner", "-loglevel", "error", "-y", "-i", src, "-vf", "format=yuv420p"]
                   + CODECS[codec][0](crf) + [enc], check=True, env=dict(os.environ, SVT_LOG="1"))
    enc_s = time.time() - t0
    pk = subprocess.run(["ffprobe", "-v", "error", "-select_streams", "v", "-show_entries", "packet=size",
                         "-of", "csv=p=0", enc], capture_output=True, text=True, check=True).stdout.split()
    sizes = [int(x.strip(",")) for x in pk if x.strip(",")]
    # 编出来的帧数必须和源一致（磁盘满、临时文件被删都会留下截断的结果，不能记进表里）。
    if abs(len(sizes) - src_frames(src)) > 1:
        os.remove(enc)
        raise subprocess.CalledProcessError(1, "frame-count-mismatch")
    csv = os.path.join(OUT, f"psnr_{scene}_{codec}_{crf}.csv")
    cmd = (f"{BIN} psnr {W} {H} <(ffmpeg -loglevel error -i {src} -vf format=yuv420p -f rawvideo -) "
           f"<(ffmpeg -loglevel error -i {enc} -f rawvideo -pix_fmt yuv420p -) {csv}")
    subprocess.run(["bash", "-c", cmd], check=True)
    stops, moving = [], []
    for l in open(csv).read().split("\n")[1:]:
        p = l.split(",")
        if len(p) == 4 and p[3] != "NaN" and int(p[2]) > 0:
            (stops if p[0] == "stop" else moving).append(float(p[3]))
    os.remove(enc)
    ok = sum(1 for s in stops if s >= THRESH)
    r = dict(scene=scene, codec=codec, crf=crf, frames=len(sizes), bytes=sum(sizes), first=sizes[0],
             enc_s=round(enc_s, 1), stops=len(stops), stops_ok=ok,
             stop_p10=sorted(stops)[len(stops) // 10] if stops else None,
             stop_med=sorted(stops)[len(stops) // 2] if stops else None,
             moving_med=sorted(moving)[len(moving) // 2] if moving else None,
             passed=bool(stops) and ok >= NEED * len(stops))
    with open(RES, "a") as f:
        f.write(json.dumps(r) + "\n")
    return r


# 每个编码器从经验上最可能的档位开始找（第一个场景二分得到的结果），省掉一半编码。
START = {"x264": 16, "x265": 20, "svtav1": 32}


def search(scene, codec):
    """找通过的最大 CRF：从 START 出发，通过就往上走到不通过为止，不通过就往下走到通过为止。"""
    grid = CODECS[codec][1]
    d = done()

    def get(i):
        r = d.get((scene, codec, grid[i])) or run_one(scene, codec, grid[i])
        print(scene, codec, grid[i], "pass" if r["passed"] else "fail", r["bytes"], r["stop_med"], flush=True)
        return r

    i = grid.index(START[codec])
    r = get(i)
    step = 1 if r["passed"] else -1
    best = r if r["passed"] else None
    while 0 <= i + step < len(grid):
        i += step
        r = get(i)
        if step == 1 and not r["passed"]:
            break
        if r["passed"]:
            best = r
            if step == -1:
                break
    return best


if __name__ == "__main__":
    for scene in sys.argv[1:]:
        for codec in CODECS:
            try:
                search(scene, codec)
            except subprocess.CalledProcessError as e:
                # 一次编码失败（例如进程被杀）不拖累后面的；失败的组合下次重跑会补上。
                print("FAILED", scene, codec, e.returncode, flush=True)
