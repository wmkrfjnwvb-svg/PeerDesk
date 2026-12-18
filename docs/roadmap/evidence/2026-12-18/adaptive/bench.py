"""在各自检出目录构建同一软件编码夹具。输出目录在仓库之外，使用新名字。"""
import csv
import hashlib
import json
import os
from pathlib import Path
import statistics
import subprocess
import sys

HERE = Path(__file__).resolve().parent
CASES = ("baseline", "development", "simd", "speed")


def build(out, case):
    assert case in (*CASES, "complexity", "source", "grain")
    env = os.environ.copy()
    asm = case in ("simd", "speed", "complexity", "source", "grain")
    if asm:
        env.pop("OPENH264_NO_ASM", None)
    else:
        env["OPENH264_NO_ASM"] = "1"
    # 三套独立缓存。仅改变最后链接级别的两组共用一份 rlib。
    env["CARGO_TARGET_DIR"] = str(out / ("asm" if asm else case))
    events = subprocess.check_output([
        "cargo", "build", "--locked", "--release", "-p", "peerdesk-e2e",
        "--lib", "--message-format=json-render-diagnostics",
    ], env=env, text=True)
    libs = {}
    flags = []
    for event in map(json.loads, events.splitlines()):
        if event["reason"] == "compiler-artifact":
            for f in event["filenames"]:
                if f.endswith(".rlib"):
                    libs[event["target"]["name"]] = Path(f)
        elif event["reason"] == "build-script-executed" and "#openh264-sys2@" in event["package_id"]:
            directory = Path(event["out_dir"])
            for group, member in (("common", "mc_luma.o"), ("encoder", "quant.o"),
                                  ("decoder", "intra_pred.o"), ("processing", "downsample_bilinear.o")):
                archive = directory / f"libopenh264_{group}.a"
                flags.append(member in subprocess.check_output(["ar", "t", archive], text=True).splitlines())
    assert flags == [asm] * 4, flags
    opt = "3" if case in ("speed", "source", "grain") else "z"
    args = ["rustc", "--edition", "2021", f"-Copt-level={opt}", "-Cpanic=abort",
            "-Ccodegen-units=1", "-Clto=fat", "-L", f"dependency={libs['peerdesk_core'].parent}"]
    deps = ["peerdesk_core", "peerdesk_e2e", "peerdesk_media"]
    source = HERE / ("source.rs" if case == "source" else "drag.rs")
    if case == "grain":
        source = HERE.parent / "grain" / "grain.rs"
    if case == "complexity":
        deps += ["openh264", "openh264_sys2"]
        source = out / "compare.rs"
        source.write_text((HERE / source.name).read_text())
        soft = Path("crates/media/src/soft.rs").read_text()
        assert soft.count("Complexity::Low") == 1
        for level in ("High", "Medium"):
            (out / f"{level}.rs").write_text(soft.replace("Complexity::Low", f"Complexity::{level}"))
    for key in deps:
        args.extend(["--extern", f"{key}={libs[key]}"])
    subprocess.run([*args, source, "-o", out / case], env=env, check=True)


def run(out, count):
    rows = []
    reference = None
    for n in range(count):
        for case in (CASES if n % 2 == 0 else reversed(CASES)):
            stream = out / f"{case}-{n}.264"
            text = subprocess.check_output([out / case, stream], text=True)
            parsed = list(csv.DictReader(text.splitlines()))
            data = stream.read_bytes()
            if reference is None:
                reference = data
            assert data == reference and len(parsed) == 25
            digest = hashlib.sha256(data).hexdigest()
            for r in parsed:
                rows.append(dict(case=case, iteration=n, sha256=digest, **r))
            print(case, n, digest, flush=True)
    with (out / "drag.csv").open("x", newline="") as f:
        writer = csv.DictWriter(f, fieldnames=rows[0], lineterminator="\n")
        writer.writeheader()
        writer.writerows(rows)
    return rows


def report(rows):
    print("构建 项目 帧数 中位数 P95 最大值（微秒）")
    assert {r["case"] for r in rows} == set(CASES)
    assert len({r["sha256"] for r in rows}) == 1
    for case in CASES:
        for k in ("task_us", "convert_us", "encoder_us"):
            samples = sorted(int(r[k]) for r in rows if r["case"] == case and int(r["id"]))
            print(case, k, len(samples), statistics.median(samples),
                  samples[(95 * len(samples) - 1) // 100], samples[-1])


if __name__ == "__main__":
    action, output, value = sys.argv[1:]
    folder = Path(output).resolve()
    if action == "build":
        build(folder, value)
    elif action == "run":
        report(run(folder, int(value)))
    else:
        raise SystemExit("bench.py build 输出目录 组名 或 bench.py run 输出目录 轮数")
