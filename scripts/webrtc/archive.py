"""Preserve an immutable run in 12 MiB Zstd volumes. Never remove the source."""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess

CHUNK = 12 * 1024 * 1024


def check(dest: Path) -> None:
    index = json.loads((dest / "manifest.json").read_text(encoding="utf-8"))
    actual = sorted(p.name for p in dest.glob("*.part*"))
    expected = [f"logs.tar.zst.part{i:06}" for i in range(1, len(index["parts"]) + 1)]
    if not expected or actual != expected:
        raise ValueError("missing or extra volume")
    stream = hashlib.sha256()
    with subprocess.Popen(["zstd", "-tq", "-"], stdin=subprocess.PIPE) as zstd:
        for name, entry in zip(actual, index["parts"]):
            data = (dest / name).read_bytes()
            if name != entry["name"] or len(data) != entry["bytes"] or hashlib.sha256(data).hexdigest() != entry["sha256"]:
                raise ValueError(f"mismatch: {name}")
            zstd.stdin.write(data)
            stream.update(data)
        zstd.stdin.close()
        if zstd.wait() or stream.hexdigest() != index["sha256"]:
            raise ValueError("Zstd stream integrity failure")


def pack(source: Path, dest: Path) -> None:
    if not source.is_dir() or dest == source or source in dest.parents:
        raise ValueError("archive outside the existing run directory")
    if not any(p.is_file() for p in source.rglob("result.tsv")):
        raise ValueError("no recorded scene results")
    dest.mkdir(parents=True, exist_ok=False)
    parts = []
    stream = hashlib.sha256()
    # A partial archive has no READY marker. Errors from both pipeline stages count.
    with subprocess.Popen(["tar", "-C", str(source), "-cf", "-", "."], stdout=subprocess.PIPE) as tar:
        with subprocess.Popen(["zstd", "-19", "-T2", "-qc"], stdin=tar.stdout, stdout=subprocess.PIPE) as zstd:
            tar.stdout.close()
            while data := zstd.stdout.read(CHUNK):
                name = f"logs.tar.zst.part{len(parts)+1:06}"
                (dest / name).write_bytes(data)
                stream.update(data)
                parts.append(dict(name=name, bytes=len(data), sha256=hashlib.sha256(data).hexdigest()))
            if zstd.wait() or tar.wait():
                raise RuntimeError("archive pipeline failed")
    manifest = dict(parts=parts, sha256=stream.hexdigest(), compression="zstd -19", volume_bytes=CHUNK)
    (dest / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
    (dest / "SHA256SUMS").write_text("".join(f"{p['sha256']}  {p['name']}\n" for p in parts), encoding="ascii")
    check(dest)
    (dest / "READY").write_text(stream.hexdigest() + "\n", encoding="ascii")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("--pack", type=Path, metavar="NEW_DIRECTORY")
    args = parser.parse_args()
    if args.pack:
        pack(args.directory.resolve(), args.pack.resolve())
    else:
        check(args.directory.resolve())
