"""Build PeerDesk against pinned WebRTC and reviewed patches. Cargo never checks out sources."""
from __future__ import annotations

import argparse
from contextlib import contextmanager
import hashlib
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile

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


def depot_python(depot: Path) -> Path | None:
    marker = depot / "python3_bin_reldir.txt"
    if not marker.is_file():
        return None
    relative = Path(marker.read_text(encoding="utf-8").strip())
    if relative.anchor or ".." in relative.parts or not relative.parts:
        raise SystemExit("invalid depot_tools Python location")
    python = depot / relative / ("python3.exe" if sys.platform == "win32" else "python3")
    return python if python.is_file() else None


def invoke(cwd: Path, *args: str, output: bool = False) -> str:
    if sys.platform == "win32":
        # Keep GN's quoted --args and git's HEAD^{tree} out of cmd.exe.
        if args[0] == "git":
            args = ("git.exe", *args[1:])
        elif args[0] in {"gn", "autoninja", "gclient"}:
            depot = Path(os.environ["DEPOT_TOOLS_DIR"])
            interpreter = (depot / ".cipd_bin/vpython3.exe" if args[0] == "gclient"
                           else depot_python(depot))
            if not interpreter or not interpreter.is_file():
                raise SystemExit("missing depot_tools interpreter")
            args = (str(interpreter), str(depot / (args[0] + ".py")), *args[1:])
    tool = shutil.which(args[0])
    if not tool:
        raise SystemExit(f"missing command {args[0]}")
    cmd = [tool, *args[1:]]
    if output:
        return subprocess.check_output(cmd, cwd=cwd, text=True, encoding="utf-8").strip()
    subprocess.run(cmd, cwd=cwd, check=True)
    return ""


def bootstrap(depot: Path) -> None:
    # Disabling self-update also skips gclient's normal Python bootstrap.
    # Initialize the locked checkout without fetching a newer depot_tools.
    if sys.platform == "win32":
        vpython = depot / ".cipd_bin/vpython3.exe"
        if not vpython.is_file():
            invoke(depot, "cmd.exe", "/d", "/c", "cipd_bin_setup.bat")
            if not vpython.is_file():
                raise SystemExit("depot_tools CIPD bootstrap incomplete")
        if not depot_python(depot):
            invoke(depot, "cmd.exe", "/d", "/c", r"bootstrap\win_tools.bat")
    elif not depot_python(depot):
        invoke(depot, "bash", "ensure_bootstrap")
    # ensure_bootstrap may return success even when a download failed.
    if not depot_python(depot):
        raise SystemExit("depot_tools Python bootstrap incomplete")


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
        invoke(depot, "git", "-c", "core.autocrlf=false", "checkout", "--detach", DEPOT)
    if invoke(depot, "git", "rev-parse", "HEAD", output=True) != DEPOT:
        raise SystemExit("depot_tools revision mismatch")
    invoke(depot, "git", "diff", "--exit-code", "--quiet", "HEAD", "--", ".")
    os.environ.update(PATH=str(depot) + os.pathsep + os.environ["PATH"],
                      DEPOT_TOOLS_DIR=str(depot), DEPOT_TOOLS_BOOTSTRAP_PYTHON3="1",
                      DEPOT_TOOLS_UPDATE="0", DEPOT_TOOLS_WIN_TOOLCHAIN="0")
    bootstrap(depot)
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


# Checked preimages and postimages keep the experiment tied to the reviewed
# WebRTC files. Apply in a scratch tree before touching the SDK work copy.
RECEIVER_PATCHES = ("reorder.patch", "feedback.patch", "assembled.patch", "idle.patch", "demand.patch")

REORDER = {
    "modules/congestion_controller/goog_cc/goog_cc_network_control.h": (
        "717c6f427f4e97d802bf75b4e06b52cb877fdc3d9928aa5c429d05bee4e312a2",
        "33be694dee69d108e2cd0475977e2388fce338dfb9815cc8e01f41412c2083f2"),
    "modules/congestion_controller/goog_cc/probe_controller.h": (
        "4209fab18d5102866124619b1bdd7868ca5e34ecf827a826e1564cf2f7319110",
        "b9c2697d0356a3660ba0ddbbbd32304b670d506f48bbec73d9f8a260902bc26b"),
    "modules/congestion_controller/goog_cc/probe_controller.cc": (
        "0636cb43d4904e181088ba0e151cf193ec14da79ebce0201b84db142d903041f",
        "2569bcf751a43ed348cbdafcee94b3987d4a68d36e87f1a2a6ccfdd86d3bc17b"),
    "modules/pacing/pacing_controller.cc": (
        "b4f4d95ee346039a0f418e51eb2c1011d4e47e3e159dd0fe8be63e9d8e128e5f",
        "e11a680a016735ebae8581fe8e51f4683509017d710c62b806680030eeecb97b"),
    "modules/pacing/pacing_controller.h": (
        "131637ad4b57f44c0125faea089a58fadd8e990416c15767da0de2d7efb63f0b",
        "b3a61853e9e598b9d5829eb8c0366949467828187956822d00fb179703b173ec"),
    "modules/rtp_rtcp/source/rtp_rtcp_impl2.cc": (
        "2634c893913ce612f878a076947a83a29e10801ea8472e0e01cdc65631be3440",
        "c95373c56d37d8667d59f61fac198a00e0db2709bebb5b3138921b6755feabf1"),
    "video/video_receive_stream2.cc": (
        "531aafc024166187bff1b535662244b7626f4b6c9564e030926087af8d1deb30",
        "95740104b3de9718c90e4a718d37a6e793c6448d8d2aef69a379ff0b4b9ca1bc"),
    "video/video_receive_stream2.h": (
        "caf1550a0e93c86ae5eb5b5f835374401e5c5cef7b70ce5393865a37283871e1",
        "64453bd06e78172a513da401c424578689b966a8179be063739540ba58c06b89"),
    "modules/video_coding/h26x_packet_buffer.h": (
        "2f5ca9d6a840a435296d9b70292615a5c9adcce47e5fb9c9570ac786b4269588",
        "d83e0dc89cfae9423801a4cc61f592960ee3d36bdd6f1185843ba4e0dec2cabe"),
    "modules/video_coding/h26x_packet_buffer.cc": (
        "75155a7d94606c8b1234d135a36f176c8feccac30e062218a0fb49bb3fd96bc5",
        "37991f9581f7fe84c3e12a18be2b8fb1e46366c794aea6eb6f8f784429154d6a"),
    "modules/remote_bitrate_estimator/BUILD.gn": (
        "ec9b39ce236c19a2584ed959f41305209320ea0eaa23c0c9dcfa54825915f686",
        "bc4a64b3506f753db119b8bc08d45c72bd661cb19ac6ca8698a4301aa9ac32ae"),
    "modules/remote_bitrate_estimator/congestion_control_feedback_tracker.h": (
        "5675eac8f841e0f3dc980039e77db89d3d7dc9d3bb2bf3aae71b903ccf348d16",
        "dd4d0765ebb91a6658b4cfac0a916c3ab87e547801a3bea4a448dcaddbee39b6"),
    "modules/remote_bitrate_estimator/congestion_control_feedback_generator.h": (
        "5ef9f70897632c0b21572a915ed649c4b7c2b94404bd5692343d014bb74b7f20",
        "9550baed573f69d919173d48e413c29a59fe52c71076a39188ce88fb1b9f62ca"),
    "modules/remote_bitrate_estimator/congestion_control_feedback_generator.cc": (
        "98808e4ff1af07e187db23923dcdfeacf7802a3edf44a54209e0ff5048230525",
        "e6dcd39d54adfd8b5ea8d1426d3ad61a83cfe73c8589835bfb485dab4a11b2f0"),
    "modules/congestion_controller/receive_side_congestion_controller.cc": (
        "857a5cf1aeef078afa68e1badfe682643b97875cc63625ec4c69b1f3e38f35a1",
        "ff764ad762716abe89bc6a927f585b12431f63440c21a10f06783c5ec2643894"),

    "modules/video_coding/nack_requester.h": ("c1b29141494448b5d5fca5f435234485e0a361b3faaf7ea95104bf5d5d00e5f0",
                         "77e58471652cf03a528dc9d107f1a8a9f6c72109fa362c54f3ea3c94cb491035"),
    "modules/video_coding/nack_requester.cc": ("b76608f35d53d9506e0f82312ca9e2d8dc32fc4e793c2fbbe1277c7294442d46",
                          "8fea84a4680d4030009b8265b5d41cceb6f9281879880676dc4f62dc63a73756"),
}


def replace_source(path: Path, data: bytes) -> None:
    # Do not truncate a source on ENOSPC or mutate a hard-linked checkout.
    with tempfile.TemporaryDirectory(dir=path.parent) as temp:
        staged = Path(temp) / path.name
        staged.write_bytes(data)
        shutil.copymode(path, staged)
        staged.replace(path)


@contextmanager
def native_build_lock(src: Path):
    # GN rewrites the output graph even for tests that use unmodified sources.
    # Keep the existing lock path shared with builders from other worktrees.
    lock = src.parent / ".peerdesk-reorder-build"
    try:
        lock.mkdir()
    except FileExistsError:
        raise SystemExit(f"WebRTC checkout already in use: {lock}") from None
    try:
        yield
    finally:
        lock.rmdir()


@contextmanager
def receiver_experiment(src: Path):
    with native_build_lock(src), _stage_patches(src):
        yield


@contextmanager
def _stage_patches(src: Path):
    saved = {}
    changed = {}
    installed = []
    try:
        with tempfile.TemporaryDirectory(dir=src.parent) as temp:
            base = Path(temp)
            for name, (before, _) in REORDER.items():
                path = src / name
                if path.is_symlink() or not path.is_file():
                    raise SystemExit(f"expected normal file {path}")
                saved[path] = path.read_bytes()
                plain = saved[path].replace(b"\r\n", b"\n")
                if hashlib.sha256(plain).hexdigest() != before:
                    raise SystemExit(f"unreviewed WebRTC input {name}")
                (base / name).parent.mkdir(parents=True, exist_ok=True)
                (base / name).write_bytes(plain)
            # The temporary source and its patches must both use LF, even on a
            # CRLF checkout. Keep the original bytes for SDK identity and rollback.
            patches = [base / name for name in RECEIVER_PATCHES]
            for patch in patches:
                patch.write_bytes((NATIVE / patch.name).read_bytes().replace(b"\r\n", b"\n"))
            invoke(base, "git", "-c", "core.autocrlf=false", "apply", "--no-index",
                   "--unidiff-zero", "--whitespace=error", *map(str, patches))
            for name, (_, after) in REORDER.items():
                path = src / name
                result = base / name
                if digest(result) != after:
                    raise SystemExit(f"unexpected WebRTC patch output {name}")
                changed[path] = result.read_bytes()
        for path, replacement in changed.items():
            if path.read_bytes() != saved[path]:
                raise SystemExit(f"WebRTC changed during staging {path}")
            installed.append(path)
            replace_source(path, replacement)
        yield
    finally:
        conflicts = []
        for path in reversed(installed):
            try:
                if not path.is_file() or path.is_symlink():
                    conflicts.append(path)
                    continue
                current = path.read_bytes()
                if current == changed[path]:
                    replace_source(path, saved[path])
                elif current != saved[path]:
                    conflicts.append(path)
            except OSError:
                conflicts.append(path)
        if conflicts:
            raise SystemExit(f"concurrent change in WebRTC work tree {conflicts}")


def stage_native(native: Path, destination: Path) -> None:
    # Ninja compares mtimes with existing objects. An older source checkout
    # can still be different from the previous build, especially when switching
    # experiments. Give each installed input its staging time, not checkout time.
    with tempfile.TemporaryDirectory(dir=destination) as temp:
        for file in sorted(native.iterdir()):
            if file.suffix in {".cc", ".h", ".gn", ".gni"}:
                staged = Path(temp) / file.name
                shutil.copyfile(file, staged)
                staged.replace(destination / file.name)


def overlay(src: Path, target: str) -> None:
    # A direct GN driver must never stamp a patched SDK identity on stock M159.
    for name, (_, after) in REORDER.items():
        if digest(src / name) != after:
            raise SystemExit(f"not staged for the receiver experiment {name}")
    destination = src / "peerdesk"
    if (destination.is_symlink() or invoke(src, "git", "ls-files", "peerdesk", output=True)
            or (destination.exists() and not (destination / ".pdr-overlay").is_file())):
        raise SystemExit("upstream/local directory conflicts with the PeerDesk overlay")
    destination.mkdir(exist_ok=True)
    (destination / ".pdr-overlay").touch()
    stage_native(NATIVE, destination)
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
        # Match the validated M159 C++ build in both desktop and simulation.
        'enable_rust=false', 'rtc_rust=false',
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
    with receiver_experiment(src):
        for target in targets:
            build(src, opts.out.resolve(), target, opts.jobs)


if __name__ == "__main__":
    main()
