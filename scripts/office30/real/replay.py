"""Offline regression replay. No raw logs, live peers, displays or network required."""
import argparse
import csv
import hashlib
import itertools
import json
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile

HERE = Path(__file__).resolve().parent
DATA = HERE.parents[2] / "benchmarks/office/office30-replay"


def check(ok, message):
    if not ok:
        raise ValueError(message)


def sha(path):
    h = hashlib.sha256()
    with path.open("rb") as f:
        for buf in iter(lambda: f.read(1 << 20), b""):
            h.update(buf)
    return h.hexdigest()


def files(data, group="inputs"):
    items = {}
    for row in (data / (group.upper() + ".sha256")).read_text().splitlines():
        digest, name = row.split()
        path = Path(name)
        check(not path.is_absolute() and ".." not in path.parts and path.parts[0] == group,
              "invalid archive index")
        items[name] = digest
    return items


def restore(data, out, group="inputs"):
    # Copy only the expected numeric tables, never links or arbitrary tar members.
    expected = files(data, group)
    packed = data / group
    parts = sorted(packed.glob(group + ".tar.xz.*"))
    check(parts and all(part.name == f"{group}.tar.xz.{i:03d}" for i, part in enumerate(parts)),
          "incomplete input archive")
    combined = out / (group + ".tar.xz")
    with combined.open("xb") as f:
        for part in parts:
            with part.open("rb") as src:
                shutil.copyfileobj(src, f)
    with tarfile.open(combined, "r:xz") as tar:
        for member in tar:
            if member.isdir():
                continue
            check(member.isfile() and member.name in expected, "unknown archive member")
            target = out / member.name
            target.parent.mkdir(parents=True, exist_ok=True)
            with tar.extractfile(member) as src, target.open("xb") as dst:
                shutil.copyfileobj(src, dst)
    combined.unlink()
    return out / group


def verify(data, inputs, group="inputs"):
    for name, digest in files(data, group).items():
        path = inputs / Path(name).relative_to(group)
        check(sha(path) == digest, f"input changed: {name}")


def p95(values):
    ordered = sorted(values)
    return ordered[(len(ordered) * 95 + 99) // 100 - 1] if ordered else None


def summarize(source, samples):
    fields = ("encode_us", "age_us", "queue_us", "rtt_us", "cover_us", "paced_us", "clock_wait_us")
    series = {key: [] for key in fields}
    count = large = content = eligible = pending = total = 0
    for recorded, model in samples:
        check(all(recorded[k] == model[k] for k in ("source", "frame_id", "done_us")), "unpaired frame")
        count += 1
        size = int(recorded["bytes"])
        total += size
        large += size >= 100_000
        content += recorded["kind"] == "0"
        done = int(recorded["done_us"])
        if recorded["capture_us"]:
            series["age_us"].append(done - int(recorded["capture_us"]))
        if recorded["settled_us"]:
            series["cover_us"].append(int(recorded["settled_us"]) - done)
        for key in ("encode_us", "queue_us", "rtt_us"):
            if recorded[key]:
                series[key].append(int(recorded[key]))
        if model["service_bps"]:
            eligible += 1
            pending += not model["paced_us"]
        for key in ("paced_us", "clock_wait_us"):
            if model[key]:
                series[key].append(int(model[key]))
    result = dict(source=source, frames=count, content=content, payload_bytes=total,
                  large=large, paced_eligible=eligible, paced_censored=pending,
                  paced_over_period=sum(t > 33_333 for t in series["paced_us"]),
                  clock_early=sum(t > 0 for t in series["clock_wait_us"]))
    for key, values in series.items():
        result[key+"_n"] = len(values)
        result[key+"_p95"] = p95(values)
    return result


def sender(inputs, timeline, target):
    with (inputs / "frames.csv").open() as src, timeline.open() as dst:
        rows = zip(csv.DictReader(src), csv.DictReader(dst), strict=True)
        summaries = [summarize(source, group) for source, group in
                     itertools.groupby(rows, lambda pair: pair[0]["source"])]
    with (inputs / "coverage.csv").open() as f:
        expected = {r["source"]: int(r["frames"]) for r in csv.DictReader(f)
                    if r["role"] == "0" and not r["duplicate_of"] and int(r["frames"]) > 0}
    check(summaries and len(expected) == len(summaries)
          and expected == {r["source"]: r["frames"] for r in summaries}, "missing sender session")
    with target.open("x", newline="") as f:
        writer = csv.DictWriter(f, summaries[0], lineterminator="\n")
        writer.writeheader()
        writer.writerows(summaries)
    return summaries


def regressions(current, reference):
    with reference.open() as f:
        old = {r["source"]: r for r in csv.DictReader(f)}
    check(old.keys() == {r["source"] for r in current}, "sender set mismatch")
    failures = []
    for row in current:
        prev = old[row["source"]]
        for key in ("frames", "payload_bytes", "paced_eligible"):
            check(int(prev[key]) == row[key], "incomparable workload")
        for key in ("paced_censored", "paced_over_period", "paced_us_p95"):
            if prev[key] and (row[key] is None or row[key] > int(prev[key])):
                failures.append(dict(source=row["source"], metric=key, before=int(prev[key]), after=row[key]))
    return failures


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--trace", type=Path, required=True, help="compiled office_trace example")
    parser.add_argument("--data", type=Path, default=DATA)
    parser.add_argument("--inputs", type=Path, help="reuse verified extracted inputs")
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--reference", type=Path, help="frozen sender.csv for per-recording checks")
    args = parser.parse_args(argv)
    out = args.out
    out.mkdir(parents=True)
    inputs = args.inputs or restore(args.data, out)
    verify(args.data, inputs)
    timeline = out / "timeline.csv"
    subprocess.run([args.trace.resolve(), inputs / "sender", timeline], check=True)
    rows = sender(inputs / "sender", timeline, out / "sender.csv")
    # Incomplete recordings are never pooled with complete ones.
    partial = out / "partial"
    partial.mkdir()
    for name in ("frames.csv", "feedback.csv", "coverage.csv"):
        shutil.copyfile(inputs / "sender" / ("partial_" + name), partial / name)
    subprocess.run([args.trace.resolve(), partial, partial / "timeline.csv"], check=True)
    sender(partial, partial / "timeline.csv", partial / "sender.csv")
    subprocess.run([sys.executable, "-B", HERE / "receiver.py", "replay", "--input",
                    inputs / "receiver", "--out", out / "receiver"], check=True)
    subprocess.run([sys.executable, "-B", HERE / "text.py", "--replay",
                    inputs / "text/timeline.csv.gz", "--out", out / "text"], check=True)
    with (out / "text/issues.csv").open() as f:
        issues = sum(1 for _ in csv.DictReader(f))
    failures = regressions(rows, args.reference) if args.reference else []
    totals = {k: sum(row[k] for row in rows) for k in ("frames", "large", "content", "paced_eligible",
              "paced_over_period", "paced_censored", "clock_wait_us_n", "clock_early")}
    result = dict(sha256=sha(args.trace), inputs_sha256=sha(args.data / "INPUTS.sha256"),
                  senders=len(rows), **totals, text_intervals=issues,
                  receiver=json.loads((out / "receiver/summary.json").read_text()),
                  integrity="pass", pacing_regression=("fail" if failures else "pass")
                  if args.reference else "unscored", failures=failures,
                  actual_motion_30fps="unknown", actual_quality_vs_v1="unknown")
    (out / "summary.json").write_text(json.dumps(result, indent=2)+"\n")
    print(json.dumps(totals), result["pacing_regression"])
    return int(bool(failures))


if __name__ == "__main__":
    sys.exit(main())
