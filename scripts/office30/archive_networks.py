"""Lossless batch network.csv.gz shards. Python 3.10+, zstd and office_regzip.

Build the helper with the same Cargo.lock as batch:
  cargo build --locked --release -p peerdesk-e2e --example office_regzip
Run pack SUITE ARCHIVE, verify ARCHIVE, or restore ARCHIVE SUITE.
Each command takes --regzip PATH and optional --expect COUNT. The printed
SHA-256 of SHA256SUMS can be pinned externally via --expect-sha256.
"""
import argparse
from concurrent.futures import ThreadPoolExecutor
import gzip
from hashlib import sha256
import io
import json
import os
from pathlib import Path
import re
import subprocess
import tarfile
from tempfile import TemporaryDirectory

LIMIT = 25 * 1024**2
CHUNK = 6
LOG = "network.csv.gz"


def require(ok, message):
    if not ok:
        raise ValueError(message)


def digest(data):
    return sha256(data).hexdigest()


# The release's reversible column transform, including original elapsed_ns.
HEADER = b"trace_id,step,at_us,elapsed_ns,phase,call_id,parent_id,function,frame_id,media_seq,feedback_seq,detail\n"


def split(raw):
    # Strip variable wall-clock fields before comparing the two simulator logs.
    # For unfamiliar records, store the original CSV unmodified.
    if not raw.startswith(HEADER):
        return raw, b""
    lines = io.BytesIO(raw)
    lines.readline()
    stable = bytearray()
    elapsed = bytearray()
    prefix = None
    previous = 0
    for i, line in enumerate(lines, 1):
        parts = line.split(b",", 4)
        if len(parts) != 5:
            return raw, b""
        key, step, at, wall, detail = parts
        if prefix is None:
            prefix = key
            stable.extend(key + b"\n")
        if (key != prefix or step != str(i).encode() or not wall.isdigit()
                or wall != str(int(wall)).encode() or not line.endswith(b"\n")):
            return raw, b""
        now = int(wall)
        elapsed.extend(str(now - previous).encode() + b"\n")
        previous = now
        stable.extend(at + b"," + detail)
    return (bytes(stable), bytes(elapsed)) if elapsed else (raw, b"")


def combine(stable, elapsed):
    if not elapsed:
        return stable
    source = io.BytesIO(stable)
    key = source.readline().removesuffix(b"\n")
    raw = bytearray(HEADER)
    clock = 0
    for i, (row, delta) in enumerate(zip(source, io.BytesIO(elapsed), strict=True), 1):
        clock += int(delta)
        at, detail = row.split(b",", 1)
        raw.extend(b",".join((key, str(i).encode(), at, str(clock).encode(), detail)))
    return bytes(raw)


def regzip(binary, raw, key):
    try:
        return subprocess.run([str(binary.resolve())], input=raw, stdout=subprocess.PIPE,
                              check=True).stdout
    except (OSError, subprocess.CalledProcessError) as exc:
        raise ValueError(f"{key}: office_regzip failed: {exc}") from exc


def check_gzip(data, row):
    require(len(data) == row["gzip_bytes"] and digest(data) == row["gzip_sha256"],
            f"{row['world']}: cannot reproduce network.csv.gz byte-for-byte, "
            "check flate2 version, fast compression and explicit flush")


def add(tar, name, data):
    member = tarfile.TarInfo(name)
    member.size = len(data)
    tar.addfile(member, io.BytesIO(data))


def shard(root, out, keys, binary):
    name = f"{keys[0]}-{keys[-1]}.tar.zst"
    path = out/name
    rows = []
    with path.open("xb") as dest, subprocess.Popen(
            ["zstd", "-q", "-18", "--long=26", "-T2", "-c"],
            stdin=subprocess.PIPE, stdout=dest) as codec:
        with codec.stdin, tarfile.open(mode="w|", fileobj=codec.stdin, format=tarfile.USTAR_FORMAT) as tar:
            for key in keys:
                data = (root/key/LOG).read_bytes()
                raw = gzip.decompress(data)
                require(raw, f"{key}: empty network trace")
                body, clock = split(raw)
                row = dict(world=key, gzip_bytes=len(data), gzip_sha256=digest(data),
                           csv_bytes=len(raw), csv_sha256=digest(raw),
                           data_bytes=len(body), ns_bytes=len(clock))
                require(combine(body, clock) == raw, f"{key}: transform mismatch")
                check_gzip(regzip(binary, raw, key), row)
                add(tar, key+".data", body)
                add(tar, key+".ns", clock)
                rows.append(row)
        require(codec.wait() == 0, f"{name}: zstd compression failed")
    size = path.stat().st_size
    if size >= LIMIT:
        require(len(keys) > 1, f"{keys[0]} alone exceeds shard limit")
        path.unlink()  # Only the temporary shard created by this invocation.
        cut = len(keys)//2
        return shard(root, out, keys[:cut], binary) + shard(root, out, keys[cut:], binary)
    return [dict(name=name, bytes=size, sha256=digest(path.read_bytes()), files=rows)]


def pack(root, out, binary, count, jobs):
    require(not root.is_symlink() and root.is_dir(), "expected one input suite")
    keys = sorted(p.name for p in root.iterdir() if p.is_dir())
    require(keys and (count is None or len(keys) == count), "unexpected world count")
    for k in keys:
        f = root/k/LOG
        require(re.fullmatch("[0-9a-f]{16}", k) and not f.parent.is_symlink() and f.is_file()
                and not f.is_symlink(), f"{k}: expected a world directory with {LOG}")
    require(not out.exists(), "use a new archive path")
    out.parent.mkdir(parents=True, exist_ok=True)
    with TemporaryDirectory(dir=out.parent) as temp:
        stage = Path(temp)/"archive"
        stage.mkdir()

        def one(i):
            return shard(root, stage, keys[i:i+CHUNK], binary)

        with ThreadPoolExecutor(max_workers=jobs) as pool:
            parts = [s for group in pool.map(one, range(0, len(keys), CHUNK)) for s in group]
        index = dict(schema=1, worlds=len(keys), shards=parts)
        meta = (json.dumps(index, sort_keys=True, indent=2)+"\n").encode()
        (stage/"index.json").write_bytes(meta)
        checks = checksums(meta, parts)
        (stage/"SHA256SUMS").write_bytes(checks)
        stage.rename(out)
    return index, digest(checks)


def checksums(meta, parts):
    return (digest(meta)+"  index.json\n"+"".join(
        p["sha256"]+"  "+p["name"]+"\n" for p in parts)).encode()


def inventory(root, count, expected):
    require(not root.is_symlink() and all(p.is_file() and not p.is_symlink() for p in root.iterdir()),
            "expected regular archive files")
    sums = (root/"SHA256SUMS").read_bytes()
    require(expected is None or digest(sums) == expected, "archive SHA256 mismatch")
    meta = (root/"index.json").read_bytes()
    info = json.loads(meta)
    parts = info["shards"]
    require(info["schema"] == 1 and parts and sums == checksums(meta, parts), "bad archive index")
    keys, names = [], {"index.json", "SHA256SUMS"}
    for part in parts:
        rows = part["files"]
        require(1 <= len(rows) <= CHUNK, "invalid shard count")
        keys.extend(row["world"] for row in rows)
        name = part["name"]
        require(all(re.fullmatch("[0-9a-f]{16}", r["world"]) for r in rows)
                and name == rows[0]["world"]+"-"+rows[-1]["world"]+".tar.zst"
                and name not in names, "bad shard name or world")
        names.add(name)
        path = root/name
        require(0 < path.stat().st_size == part["bytes"] < LIMIT and
                digest(path.read_bytes()) == part["sha256"], f"{name}: bad shard SHA256 or size")
    require(keys == sorted(set(keys)) and len(keys) == info["worlds"]
            and (count is None or count == len(keys)), "unexpected or duplicate worlds")
    require(names == {p.name for p in root.iterdir()}, "unexpected files in archive")
    return info, digest(sums)


def read_member(tar, name, size):
    member = tar.next()
    require(member and member.isfile() and member.name == name and member.size == size,
            f"{name}: wrong archive member or size")
    return tar.extractfile(member).read()


def unpack(root, part, binary, stage):
    with (root/part["name"]).open("rb") as source, subprocess.Popen(
            ["zstd", "-q", "-dc", "--long=26"], stdin=source, stdout=subprocess.PIPE) as codec:
        with codec.stdout, tarfile.open(mode="r|", fileobj=codec.stdout) as tar:
            for row in part["files"]:
                key = row["world"]
                body = read_member(tar, key+".data", row["data_bytes"])
                clock = read_member(tar, key+".ns", row["ns_bytes"])
                raw = combine(body, clock)
                require(len(raw) == row["csv_bytes"] and digest(raw) == row["csv_sha256"],
                        f"{key}: reconstructed CSV mismatch")
                data = regzip(binary, raw, key)
                check_gzip(data, row)
                if stage is not None:
                    (stage/key).write_bytes(data)
            require(tar.next() is None, "unexpected tar member")
            while codec.stdout.read(65536):
                pass
        require(codec.wait() == 0, "zstd decompression failed")


def check_destinations(out, info):
    """Check the entire output tree before publishing even the first world."""
    for directory in (*out.absolute().parents, out):
        require(not os.path.lexists(directory) or
                (directory.is_dir() and not directory.is_symlink()),
                f"{directory}: expected a real restore directory")
    for part in info["shards"]:
        for row in part["files"]:
            folder = out/row["world"]
            require(not os.path.lexists(folder) or (folder.is_dir() and not folder.is_symlink()),
                    f"{folder}: expected a real world directory")
            require(not os.path.lexists(folder/LOG), f"{folder}: refusing to overwrite existing log")


def restore(root, out, binary, count, expected, jobs):
    info, checksum = inventory(root, count, expected)
    if out is not None:
        check_destinations(out, info)
        out.mkdir(parents=True, exist_ok=True)
    with TemporaryDirectory(dir=out) as temp:
        stage = Path(temp) if out is not None else None
        with ThreadPoolExecutor(max_workers=jobs) as pool:
            list(pool.map(lambda p: unpack(root, p, binary, stage), info["shards"]))
        if stage is not None:
            check_destinations(out, info)
            for file in stage.iterdir():
                dest = out/file.name
                dest.mkdir(exist_ok=True)
                os.link(file, dest/LOG)
    return info, checksum


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("operation", choices=("pack", "verify", "restore"))
    p.add_argument("source", type=Path)
    p.add_argument("target", type=Path, nargs="?")
    p.add_argument("--regzip", required=True, type=Path)
    p.add_argument("--expect", type=int, help="expected number of worlds in this suite")
    p.add_argument("--expect-sha256", help="expected SHA256 of SHA256SUMS for verify or restore")
    p.add_argument("--jobs", type=int, choices=range(1, 5), default=1)
    args = p.parse_args()
    if (args.operation == "verify") != (args.target is None):
        p.error("pack and restore require a target, verify takes only a source")
    try:
        if args.operation == "pack":
            require(not args.expect_sha256, "use --expect-sha256 on verify or restore")
            info, checksum = pack(args.source, args.target, args.regzip, args.expect, args.jobs)
        else:
            info, checksum = restore(args.source, args.target, args.regzip, args.expect,
                                     args.expect_sha256, args.jobs)
    except (OSError, ValueError, KeyError, TypeError, EOFError, tarfile.TarError) as exc:
        p.error(str(exc))
    print(f"{info['worlds']} worlds, {len(info['shards'])} shards, SHA256SUMS sha256={checksum}")


if __name__ == "__main__":
    main()
