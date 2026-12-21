"""Check the desktop padding trial and the upstream M159 pacer on a prepared Linux tree."""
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
    if out.is_absolute() or ".." in out.parts or not (src / out / "args.gn").is_file():
        raise SystemExit("specify an existing output directory relative to the WebRTC source")
    if build.invoke(src, "git", "rev-parse", "HEAD", output=True) != build.REV:
        raise SystemExit("unexpected WebRTC revision")
    build.invoke(src, "git", "diff", "--exit-code", "--quiet", "HEAD", "--", ".")

    def generate(label: str) -> None:
        build.invoke(src, "gn", "gen", str(out), "--script-executable=" + sys.executable,
                     "--root-target=" + label)

    with build.receiver_experiment(src):
        with tempfile.TemporaryDirectory(prefix="pd_pacing_", dir=src) as tmp:
            project = Path(tmp)
            for name in ("BUILD.gn", "pacing.cc"):
                shutil.copyfile(HERE / "pacing-check" / name, project / name)
            label = "//" + project.name + ":pacing_checks"
            try:
                generate(label)
                build.invoke(src, "ninja", "-C", str(out), "-j2", label[2:])
                # Fail independently if either set of tests disappears.
                for suite in ("ActiveVideoPaddingTest", "PacingControllerTest"):
                    subprocess.run([str(src / out / "pacing_checks"),
                                    f"--gtest_filter={suite}.*",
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
