"""Check staging and rollback against a local pinned M159 source tree."""
from pathlib import Path
import sys
import os
import tempfile
import shutil

sys.path.insert(0, str(Path(__file__).resolve().parent))
import build


def check_branch_switch(root: Path) -> None:
    # An experiment may have been checked out before the previous object
    # was built. Keep the old file linked to catch in-place truncation.
    bridge, destination = root / "native", root / "staging"
    bridge.mkdir()
    destination.mkdir()
    old_input = root / "previous.cc"
    old_input.write_text("previous")
    obj = root / "event.o"
    obj.touch()
    os.utime(obj, (1200000000, 1200000000))
    for name in ("rtc_sim_events.cc", "rtc_peer.h", "BUILD.gn", "args.gni"):
        source = bridge / name
        source.write_text("updated")
        os.utime(source, (1100000000, 1100000000))
        (destination / name).hardlink_to(old_input)
    (bridge / "experiment.patch").touch()
    build.stage_native(bridge, destination)
    assert old_input.read_text() == "previous"
    assert len(list(destination.iterdir())) == 4
    for path in destination.iterdir():
        assert path.read_text() == "updated"
        assert path.stat().st_mtime_ns > obj.stat().st_mtime_ns
        assert (bridge / path.name).stat().st_mtime_ns < obj.stat().st_mtime_ns


def check(src: Path) -> None:
    with tempfile.TemporaryDirectory() as temp:
        check_branch_switch(Path(temp))
        work = Path(temp) / "src"
        folder = work
        folder.mkdir(parents=True)
        for name in build.REORDER:
            (folder / name).parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(src / name, folder / name)
        original = {p: p.read_bytes() for p in folder.rglob("*") if p.is_file()}
        try:
            build.overlay(work, "x86_64-unknown-linux-gnu")
            raise AssertionError("stock M159 overlay accepted")
        except SystemExit as err:
            assert "not staged" in str(err)
        for failed in (False, True):
            try:
                with build.receiver_experiment(work):
                    for path in original:
                        assert build.digest(path) == build.REORDER[path.relative_to(folder).as_posix()][1]
                    if failed:
                        raise RuntimeError("simulated compiler failure")
                    for name in ("modules/pacing/pacing_controller.cc", "modules/pacing/pacing_controller.h"):
                        path = folder / name
                        staged = path.read_bytes()
                        path.write_bytes(original[path])
                        try:
                            build.overlay(work, "x86_64-unknown-linux-gnu")
                            raise AssertionError(f"partially staged M159 overlay accepted: {name}")
                        except SystemExit as err:
                            assert f"not staged for the receiver experiment {name}" in str(err)
                        finally:
                            path.write_bytes(staged)
            except RuntimeError as err:
                if not failed or str(err) != "simulated compiler failure":
                    raise
            assert all(p.read_bytes() == content for p, content in original.items())
        for name in build.REORDER:
            modified = folder / name
            modified.write_bytes(b"foreign version")
            try:
                with build.receiver_experiment(work):
                    raise AssertionError(f"unreviewed input accepted: {name}")
            except SystemExit as err:
                assert f"unreviewed WebRTC input {name}" in str(err)
            assert modified.read_bytes() == b"foreign version"
            modified.write_bytes(original[modified])
            assert all(p.read_bytes() == content for p, content in original.items())


if __name__ == "__main__":
    check(Path(sys.argv[1]).resolve())
