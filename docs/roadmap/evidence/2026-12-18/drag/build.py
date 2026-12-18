"""Linux x64 配对实验。分别从两次检出的根目录运行。"""
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys

HERE = Path(__file__).resolve().parent


def artifacts(command, env):
    result = subprocess.check_output(command + ["--message-format=json"], env=env, text=True)
    libs = {}
    for event in map(json.loads, result.splitlines()):
        if event["reason"] == "compiler-artifact":
            for f in event["filenames"]:
                if f.endswith(".rlib"):
                    libs[event["target"]["name"]] = Path(f)
    return libs


def link(libs, packages, src, target, opt):
    args = ["rustc", "--edition=2021", "-Copt-level=" + opt, "-Ccodegen-units=1",
            "-Clto=fat", "-L", "dependency=" + str(libs[packages[0]].parent)]
    if src == "render":
        args.append("-Cpanic=abort")
    for pkg in packages:
        args.extend(["--extern", f"{pkg}={libs[pkg]}"])
    subprocess.run(args + [str(HERE / (src + ".rs")), "-o", str(target)], check=True)


def build(label, out, wan=False):
    assert label in ("old", "new")
    out.mkdir(parents=True, exist_ok=True)
    env = dict(os.environ, CARGO_TARGET_DIR=str(out / ("target-" + label)))
    env.pop("OPENH264_NO_ASM", None)
    args = ["cargo"]
    if label == "new":
        subprocess.run(["nasm", "-v"], check=True)
        args += ["--config", "profile.release.package.peerdesk-net.opt-level=3"]
    else:
        env["OPENH264_NO_ASM"] = "1"
    libs = artifacts(args + ["test", "--locked", "--release", "-p", "peerdesk-net",
                             "--test", "reaction", "--no-run"], env)
    link(libs, ("peerdesk_net", "peerdesk_core", "tokio"), "wan" if wan else "session",
         out / ("loop-" + label), "3" if label == "new" else "z")
    if label == "new":
        libs = artifacts(["cargo", "build", "--locked", "--release",
                          "-p", "peerdesk-e2e", "--lib"], env)
        link(libs, ("peerdesk_e2e",), "render", out / "render", "3")
        path = out / "drag.rgb"
        with path.open("wb") as raw:
            subprocess.run([str(out / "render")], check=True, stdout=raw)
        sha = hashlib.sha256()
        with path.open("rb") as raw:
            for piece in iter(lambda: raw.read(1 << 20), b""):
                sha.update(piece)
        assert sha.hexdigest() == "06e9c6961f3904c17e83516e1c18af60188749253173884318396d4636f397f2"


if __name__ == "__main__":
    assert sys.argv[3:] in ([], ["wan"])
    build(sys.argv[1], Path(sys.argv[2]).resolve(), len(sys.argv) == 4)
