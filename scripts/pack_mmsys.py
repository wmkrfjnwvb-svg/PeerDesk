#!/usr/bin/env python3
"""Pack ground truth from the Microsoft MMSys 2024 emulated dataset using Python 3.8+.

Place this script next to the three ZIP files or one level above emulated_dataset.
  Windows   py -3 pack_mmsys.py
  mac/Linux python3 pack_mmsys.py
To specify a directory, run python3 pack_mmsys.py /data/emulated_dataset --sample-only
The script writes a sample first, then the full dataset. It reads the original ZIPs
without extracting them to disk or connecting to the network. No dependencies required.
"""
import argparse
import hashlib
import json
import math
from pathlib import Path
import sys
import zlib
from zipfile import BadZipFile, ZIP_DEFLATED, ZipFile, ZipInfo

NAMES = [f"emulated_dataset_chunk_{n}.zip" for n in range(3)]
MIB = 1024 * 1024
LIMIT = 16 * MIB
NOTICE = """Microsoft, ACM MMSys 2024 Bandwidth Estimation Challenge, emulated dataset
https://github.com/microsoft/RL4BandwidthEstimationChallenge
https://dnschallengepublic.blob.core.windows.net/bwechallenge-2023/emulated_dataset/
Khairy et al., https://arxiv.org/abs/2403.06324
CC BY 4.0 https://creativecommons.org/licenses/by/4.0/
Derived using PeerDesk pack_mmsys.py. Only the paired true_capacity and
true_loss_rate series are retained. Original units, sample order and zeroes
are preserved. Missing or non-finite values are null. No resampling or
interpolation. No timestamps are inferred. Archive and member are source
names. sha256 covers the original uncompressed JSON. The preview is a
subset of the full parts. Do not combine the preview with those parts.
"""


def locate(folder):
    for base in (folder, folder / "emulated_dataset"):
        if any((base / name).is_file() for name in NAMES):
            return base
    raise ValueError(f"Cannot find {NAMES[0]} in {folder} or its emulated_dataset subdirectory")


def inspect_archive(path):
    if not path.is_file():
        raise ValueError(f"Missing file {path}. Check that the download completed.")
    try:
        with ZipFile(path) as z:
            calls = [f for f in z.infolist() if f.filename.lower().endswith(".json")
                     and not f.filename.startswith("__MACOSX/")]
    except BadZipFile as e:
        raise ValueError(f"Invalid or incomplete ZIP file {path}. Check the download.") from e
    if not calls:
        raise ValueError(f"No JSON files found in {path.name}")
    print(f"{path.name}  {path.stat().st_size / MIB:.1f} MiB  {len(calls)} JSON files", flush=True)
    return sorted(calls, key=lambda f: f.filename)


def clean(values, field):
    if not isinstance(values, list) or not values:
        raise ValueError(f"{field} must be a nonempty array")
    for i, value in enumerate(values):
        if value is None or type(value) is int:
            continue
        if type(value) is not float:
            raise ValueError(f"{field}[{i}] is not a number")
        if not math.isfinite(value):
            values[i] = None
    return values


def reduce_record(z, info):
    try:
        if info.file_size > 128 * MIB:
            raise ValueError("JSON file exceeds 128 MiB. Check the input format.")
        raw = z.read(info)  # Reading the complete member also verifies its CRC32.
        doc = json.loads(raw)
        if not isinstance(doc, dict):
            raise ValueError("Expected a JSON object at the top level")
        cap = clean(doc.get("true_capacity"), "true_capacity")
        loss = clean(doc.get("true_loss_rate"), "true_loss_rate")
        if len(cap) != len(loss):
            raise ValueError(f"Capacity and loss arrays differ in length ({len(cap)}, {len(loss)})")
        record = dict(archive=Path(z.filename).name, member=info.filename,
                      sha256=hashlib.sha256(raw).hexdigest(),
                      true_capacity=cap, true_loss_rate=loss)
        return json.dumps(record, separators=(",", ":"), allow_nan=False).encode("utf-8")
    except (BadZipFile, ValueError, RuntimeError, OSError, zlib.error) as e:
        raise ValueError(f"Could not read {z.filename} / {info.filename} ({e})") from e


def records(archives, preview):
    for n, (path, calls) in enumerate(archives):
        count = len(calls)
        limit = min(5, count)
        indices = [(2 * i + 1) * count // (2 * limit) for i in range(limit)] if preview else range(count)
        with ZipFile(path) as z:
            for i in indices:
                if not preview and i % 100 == 0:
                    print(f"{path.name}  {i}/{count}", flush=True)
                # Preserve source names in metadata only to avoid filename collisions.
                yield f"chunk_{n}/{i:07d}.json", reduce_record(z, calls[i])


def write_part(path, rows, first):
    # Reserve room for the next record at its uncompressed size.
    temp = path.with_suffix(".zip.partial")
    used, count = 4096, 0
    item = first
    with ZipFile(temp, "x", ZIP_DEFLATED) as z:
        z.writestr(ZipInfo("NOTICE.txt"), NOTICE, ZIP_DEFLATED)
        while item is not None:
            name, data = item
            if count and (used + len(data) + 512 > LIMIT or count >= 50000):
                break
            z.writestr(ZipInfo(name), data, ZIP_DEFLATED)
            used += z.getinfo(name).compress_size + 256
            count += 1
            item = next(rows, None)
    verify_part(temp, path, count)
    return item, count


def verify_part(temp, path, count):
    with ZipFile(temp) as z:
        bad = z.testzip()
        if bad:
            raise ValueError(f"Verification failed for {bad} in {temp}")
    size = temp.stat().st_size
    if size > LIMIT:
        raise ValueError(f"{temp} exceeds the part size limit")
    sha = hashlib.sha256(temp.read_bytes()).hexdigest()
    temp.rename(path)
    with (path.parent / "SHA256SUMS.txt").open("a", encoding="ascii") as f:
        print(sha, path.name, sep="  ", file=f)
    print(f"Verified {path.name}  {count} records  {size / 1024:.1f} KiB", flush=True)


def export(out, archives, preview):
    rows = records(archives, preview)
    item = next(rows, None)
    total, index = 0, 0
    while item is not None:
        index += 1
        name = "mmsys-sample.zip" if preview else f"mmsys-part-{index:03d}.zip"
        if preview and index > 1:
            raise ValueError("Sample exceeds the part size limit. Check the input format.")
        item, count = write_part(out / name, rows, item)
        total += count
    return total


def run():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("folder", type=Path, nargs="?", default=Path(__file__).resolve().parent)
    ap.add_argument("--sample-only", action="store_true", help="Export only a sample of up to 5 records per ZIP")
    args = ap.parse_args()
    folder = args.folder.expanduser().resolve()
    base = locate(folder)
    archives = [(base / name, inspect_archive(base / name)) for name in NAMES]
    out = folder / "mmsys-export"
    seq = 1
    while out.exists():
        seq += 1
        out = folder / f"mmsys-export-{seq}"
    out.mkdir()
    print(f"Output directory: {out}", flush=True)
    export(out, archives, True)
    print("Sample ready to share. Keep all three original ZIP files.", flush=True)
    if args.sample_only:
        return
    total = export(out, archives, False)
    print(f"Export complete. Wrote {total} records. Upload mmsys-part-*.zip and SHA256SUMS.txt.")


if __name__ == "__main__":
    try:
        run()
    except (BadZipFile, ValueError, OSError, RuntimeError, zlib.error) as error:
        print(f"Export stopped: {error}", file=sys.stderr)
        sys.exit(1)
