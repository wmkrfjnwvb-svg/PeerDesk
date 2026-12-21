"""Check staging and rollback against a local pinned M159 source tree."""
from pathlib import Path
import sys
import tempfile
import shutil

sys.path.insert(0, str(Path(__file__).resolve().parent))
import build


def check(src: Path) -> None:
    with tempfile.TemporaryDirectory() as temp:
        work = Path(temp) / "src"
        relative = Path("modules")
        folder = work / relative
        folder.mkdir(parents=True)
        for name in build.REORDER:
            (folder / name).parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(src / relative / name, folder / name)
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
            except RuntimeError:
                if not failed:
                    raise
            assert all(p.read_bytes() == content for p, content in original.items())
        modified = folder / "video_coding/nack_requester.cc"
        modified.write_bytes(b"foreign version")
        try:
            with build.receiver_experiment(work):
                raise AssertionError("unreviewed input accepted")
        except SystemExit as err:
            assert "unreviewed WebRTC" in str(err)
        assert modified.read_bytes() == b"foreign version"


if __name__ == "__main__":
    check(Path(sys.argv[1]).resolve())
