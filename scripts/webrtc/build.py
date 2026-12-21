"""Build PeerDesk against unmodified, pinned WebRTC. Cargo never checks out sources."""
from __future__ import annotations

import argparse
import hashlib
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[2]
BRIDGE = ROOT / "crates/rtc"
LOCK = BRIDGE / "WEBRTC.lock"
PIN = dict(line.split("=", 1) for line in LOCK.read_text().splitlines())
REV = PIN["revision"]
DEPOT = PIN["depot_tools"]
UPSTREAM = "https://webrtc.googlesource.com/src.git"
TOOLS = "https://chromium.googlesource.com/chromium/tools/depot_tools.git"
NATIVE = BRIDGE / "native"
ABI, = re.findall(r"\bPDR_ABI = (\d+)", (NATIVE / "peerdesk_rtc.h").read_text())
SIM = False
GN_LABEL = "//peerdesk:peerdesk_rtc"
TARGETS = {
    "x86_64-unknown-linux-gnu": ("linux", "x64", "libpeerdesk_rtc.so"),
    "aarch64-unknown-linux-gnu": ("linux", "arm64", "libpeerdesk_rtc.so"),
    "aarch64-apple-darwin": ("darwin", "arm64", "libpeerdesk_rtc.dylib"),
    "x86_64-apple-darwin": ("darwin", "x64", "libpeerdesk_rtc.dylib"),
    "x86_64-pc-windows-msvc": ("win32", "x64", "peerdesk_rtc.dll"),
}


def invoke(cwd: Path, *args: str, output: bool = False) -> str:
    tool = shutil.which(args[0])
    if not tool:
        raise SystemExit(f"missing command {args[0]}")
    cmd = [tool, *args[1:]]
    if output:
        return subprocess.check_output(cmd, cwd=cwd, text=True, encoding="utf-8").strip()
    subprocess.run(cmd, cwd=cwd, check=True)
    return ""


def digest(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def inputs() -> str:
    files = [*NATIVE.iterdir(), LOCK, Path(__file__).resolve()]
    return "".join(sorted(f"{digest(f)}  {f.relative_to(ROOT).as_posix()}\n"
                          for f in files if f.is_file()))


def identity(target: str) -> str:
    return f"{REV} {target} {ABI} {'sim' if SIM else 'desktop'} {hashlib.sha256(inputs().encode()).hexdigest()}"


def checkout(work: Path) -> Path:
    for key in ("revision", "tree", "depot_tools"):
        if not re.fullmatch("[a-f0-9]{40}", PIN[key]):
            raise SystemExit("invalid WebRTC pin")
    if PIN["channel"] != "Stable":
        raise SystemExit("WebRTC must be locked to Stable")
    # Use a separate workspace per revision so a rollback cannot reuse a different DEPS tree.
    work = work / REV
    work.mkdir(parents=True, exist_ok=True)
    marker = work / ".peerdesk-build"
    if not marker.exists():
        if any(work.iterdir()):
            raise SystemExit("use an empty work directory, never a developer checkout")
        marker.write_text("PeerDesk WebRTC\n")
    depot = work / "depot_tools"
    if not depot.exists():
        depot.mkdir()
        invoke(depot, "git", "init")
        invoke(depot, "git", "remote", "add", "origin", TOOLS)
    if not (depot / "gclient").exists() or invoke(depot, "git", "rev-parse", "HEAD", output=True) != DEPOT:
        invoke(depot, "git", "fetch", "--depth=1", "origin", DEPOT)
        invoke(depot, "git", "checkout", "--detach", DEPOT)
    os.environ.update(PATH=str(depot) + os.pathsep + os.environ["PATH"],
                      DEPOT_TOOLS_UPDATE="0", DEPOT_TOOLS_WIN_TOOLCHAIN="0")
    if not (work / ".gclient").exists():
        invoke(work, "gclient", "config", "--name", "src", UPSTREAM)
    src = work / "src"
    if not (work / "synced").exists():
        invoke(work, "gclient", "sync", "--no-history", "--revision", "src@" + REV)
    if (invoke(src, "git", "rev-parse", "HEAD", output=True) != REV
            or invoke(src, "git", "rev-parse", "HEAD^{tree}", output=True) != PIN["tree"]
            or hashlib.sha256((src / "DEPS").read_bytes().replace(b"\r\n", b"\n")).hexdigest() != PIN["deps_sha256"]):
        raise SystemExit("upstream revision, tree or DEPS mismatch")
    invoke(src, "git", "diff", "--exit-code", "--quiet", "HEAD", "--", ".")
    (work / "synced").touch()
    return src


def overlay(src: Path, target: str) -> None:
    destination = src / "peerdesk"
    if (destination.is_symlink() or invoke(src, "git", "ls-files", "peerdesk", output=True)
            or (destination.exists() and not (destination / ".pdr-overlay").is_file())):
        raise SystemExit("upstream/local directory conflicts with the PeerDesk overlay")
    destination.mkdir(exist_ok=True)
    (destination / ".pdr-overlay").touch()
    for file in sorted(NATIVE.iterdir()):
        if file.suffix in {".cc", ".h", ".gn", ".gni"}:
            shutil.copy2(file, destination / file.name)
    (destination / "pdr_build_id.cc").write_text(
        '#include "peerdesk/peerdesk_rtc.h"\n'
        'extern "C" PDR_API const char* pdr_build_id(void) {\n'
        f'  return "{identity(target)}";\n'
        '}\n', encoding="ascii")


def licenses(src: Path, out: str, directory: Path) -> None:
    # Upstream's license generator calls gn desc. Pass the same custom GN root as gn gen.
    sys.path.insert(0, str(src / "tools_webrtc/libs"))
    import generate_licenses
    builder = generate_licenses.LicenseBuilder

    def describe(build_dir: str, label: str) -> str:
        return invoke(src, "gn", "desc", "--root-target=" + label, "--all", "--format=json",
                      build_dir, label, output=True)

    builder._run_gn = staticmethod(describe)
    builder([str(src / out)], [GN_LABEL]).generate_license_text(str(directory))
    (directory / "LICENSE.md").replace(directory / "WEBRTC_THIRD_PARTY_NOTICES")
    for name in ("LICENSE", "PATENTS"):
        shutil.copy2(src / name, directory / ("WEBRTC_" + name))
    shutil.copy2(LOCK, directory / LOCK.name)


def artifacts(target: str) -> list[str]:
    platform, _, lib = TARGETS[target]
    return [lib, *(["peerdesk_rtc.lib"] if platform == "win32" else []),
            "WEBRTC_LICENSE", "WEBRTC_PATENTS", "WEBRTC_THIRD_PARTY_NOTICES", LOCK.name]


def verify_sdk(directory: Path, target: str) -> None:
    expected = f"{REV} {target} {ABI}"
    if (directory / "peerdesk_rtc.version").read_text().strip() != expected:
        raise SystemExit("SDK revision, target or ABI mismatch")
    if (directory / LOCK.name).read_bytes() != LOCK.read_bytes():
        raise SystemExit("packaged Stable lock differs from repository")
    info = (directory / "build.txt").read_text()
    if info.splitlines()[0] != identity(target) or not info.endswith("\n" + inputs()):
        raise SystemExit("rebuild SDK after changing the WebRTC lock, bridge or builder")
    files = [directory / name for name in artifacts(target)] + [directory / "build.txt"]
    if any(not f.is_file() or f.is_symlink() or not f.stat().st_size for f in files):
        raise SystemExit("missing or invalid SDK file")
    if (directory / "SHA256SUMS").read_text() != "".join(f"{digest(f)}  {f.name}\n" for f in files):
        raise SystemExit("SDK output digest mismatch")


def build(src: Path, destination: Path, target: str, jobs: int | None) -> None:
    os_name, cpu, library = TARGETS[target]
    if os_name != sys.platform:
        raise SystemExit(f"build {target} on {os_name}")
    overlay(src, target)
    out = "out/peerdesk-" + cpu + ("-sim" if SIM else "")
    args = [
        f'target_cpu="{cpu}"', 'is_debug=false', 'is_component_build=false',
        'symbol_level=0', 'rtc_build_examples=false', 'rtc_build_tools=false',
        'rtc_use_h264=false', 'rtc_include_internal_audio_device=true',
        'rtc_include_tests=false', 'rtc_enable_protobuf=false',
    ]
    if SIM:
        args.append("peerdesk_simulation=true")
    if sys.platform == "linux":
        args += ["rtc_use_pipewire=false", "rtc_include_pulse_audio=false"]
    invoke(src, "gn", "gen", out, "--root-target=" + GN_LABEL, "--args=" + " ".join(args))
    flags = ["-j", str(jobs)] if jobs else []
    invoke(src, "autoninja", "-C", out, *flags, GN_LABEL[2:])
    directory = destination / target
    directory.mkdir(exist_ok=True, parents=True)
    shutil.copy2(src / out / library, directory / library)
    if os_name == "win32":
        shutil.copy2(src / out / "peerdesk_rtc.dll.lib", directory / "peerdesk_rtc.lib")
    if os_name == "darwin":
        invoke(directory, "install_name_tool", "-id", "@rpath/" + library, library)
        invoke(directory, "codesign", "--force", "--sign", "-", library)
    licenses(src, out, directory)
    (directory / "build.txt").write_bytes(
        (identity(target) + "\n" + " ".join(args) + "\n" + inputs()).encode())
    (directory / "peerdesk_rtc.version").write_text(f"{REV} {target} {ABI}\n")
    files = [directory / name for name in artifacts(target)] + [directory / "build.txt"]
    (directory / "SHA256SUMS").write_text("".join(f"{digest(f)}  {f.name}\n" for f in files))
    verify_sdk(directory, target)
    print(f"PEERDESK_RTC_DIR={destination.parent if SIM else destination}")
    print(f"Runtime search path: {directory}")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--work", type=Path)
    parser.add_argument("--out", type=Path)
    parser.add_argument("--verify-sdk", type=Path)
    parser.add_argument("--target", action="append", choices=TARGETS)
    parser.add_argument("--jobs", type=int)
    parser.add_argument("--simulation", action="store_true", help="test-only SDK in OUT/simulation")
    opts = parser.parse_args()
    global SIM
    SIM = opts.simulation
    if SIM:
        if opts.out:
            opts.out /= "simulation"
        if opts.verify_sdk:
            opts.verify_sdk /= "simulation"
    targets = opts.target or [next(line.split()[1] for line in invoke(ROOT, "rustc", "-vV", output=True).splitlines()
                                   if line.startswith("host:"))]
    if opts.verify_sdk:
        for target in targets:
            verify_sdk(opts.verify_sdk.resolve() / target, target)
        return
    if not opts.work or not opts.out:
        parser.error("set --work and --out to build")
    src = checkout(opts.work.resolve())
    for target in targets:
        build(src, opts.out.resolve(), target, opts.jobs)


if __name__ == "__main__":
    main()
