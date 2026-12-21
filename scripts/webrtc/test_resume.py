"""Exercise the actual desktop decoder adapter on a simulated M159 clock."""
import argparse
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import build


def run(src: Path, out: Path) -> None:
    # Use the stock sources, but serialize GN generation, compilation and
    # restoration with SDK staging and the other receiver checks.
    with build.native_build_lock(src):
        _run_locked(src, out)


def _run_locked(src: Path, out: Path) -> None:
    if out.is_absolute() or ".." in out.parts or not (src / out / "args.gn").is_file():
        raise SystemExit("specify an existing output directory relative to the WebRTC source")
    if build.invoke(src, "git", "rev-parse", "HEAD", output=True) != build.REV:
        raise SystemExit("unexpected WebRTC revision")
    if not (src / "peerdesk/BUILD.gn").is_file():
        raise SystemExit("prepare the PeerDesk overlay first")
    build.invoke(src, "git", "diff", "--exit-code", "--quiet", "HEAD", "--", ".")

    def generate(label: str) -> None:
        build.invoke(src, "gn", "gen", str(out), "--script-executable=" + sys.executable,
                     "--root-target=" + label)

    # Compile this worktree's adapter, not a library staged by a different trial.
    # No upstream patches or changes to the prepared SDK are needed.
    with tempfile.TemporaryDirectory(prefix="pd_resume_", dir=src) as tmp:
        project = Path(tmp)
        for name in ("BUILD.gn", "resume.cc"):
            shutil.copyfile(HERE / "resume-check" / name, project / name)
        shutil.copyfile(build.NATIVE / "rtc_codec.cc", project / "rtc_codec.cc")
        headers = project / "peerdesk"
        headers.mkdir()
        for name in ("rtc_codec.h", "rtc_decode_backlog.h", "peerdesk_rtc.h"):
            shutil.copyfile(build.NATIVE / name, headers / name)
        label = "//" + project.name + ":resume_checks"
        try:
            generate(label)
            build.invoke(src, "ninja", "-C", str(out), "-j2", label[2:])
            subprocess.run([str(src / out / "resume_checks"),
                            "--gtest_filter=DecodeBacklogTest.*",
                            "--gtest_fail_if_no_test_selected"], check=True, cwd=src)
        finally:
            generate(build.GN_LABEL)
    build.invoke(src, "git", "diff", "--exit-code", "--quiet", "HEAD", "--", ".")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path)
    parser.add_argument("out", type=Path)
    args = parser.parse_args()
    run(args.source.resolve(), args.out)
