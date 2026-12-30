"""复核同场景 crossplay 配对。按时间传入含 A、B 子目录的各轮目录。

python3 scripts/frozen_latency.py diag1 diag2
python3 scripts/frozen_latency.py --isolated --baseline SHA256 pair{1..5}

A 是冻结对照，B 是候选。--isolated 由执行者确认独占回环，--baseline 指定
冻结对照可执行文件摘要。退出 0 只代表该场景的交替实测通过，诊断和未通过退出 2。
"""
import argparse
from collections import defaultdict
import csv
from datetime import datetime, timedelta
import hashlib
import json
import math
from pathlib import Path
import re

OPS = 72
LIMIT = 60_000
SESSION = "rtt_us sent unacked delivered expired bad corrupt recovered media_bytes up_bytes down_bytes"
SOURCE = "source op subframe planned_us due_us sha256"
SHOWN = "frame shown_us width height ready kind source db"
COSTS = "media_bytes up_bytes down_bytes op_gap_us change_gap_us op_freezes change_freezes"
QUALITY = "op_p10_db p10_db"
SHA = r"[a-f0-9]{64}"


def check(valid, message):
    if not valid:
        raise ValueError(message)


def finite(value):
    number = float(value)
    check(math.isfinite(number), f"nonfinite: {value}")
    return number


def read_json(path):
    return json.loads(path.read_text(), parse_float=finite, parse_constant=finite)


def values(row, keys):
    return tuple(row[k] for k in keys.split())


def rows(directory, name, fields):
    with (directory / f"{name}.csv").open(newline="") as stream:
        reader = csv.DictReader(stream, strict=True)
        check(reader.fieldnames and len(set(reader.fieldnames)) == len(reader.fieldnames), name)
        for row in reader:
            check(None not in row and None not in row.values(), f"{name}: malformed row")
            for key in fields.split():
                if key in ("kind", "sha256"):
                    continue
                row[key] = finite(row[key]) if key.endswith("db") else int(row[key])
                check(row[key] >= 0, f"{name}: negative {key}")
            yield row


def verify_log(path, summary):
    data = (path / "run.log").read_bytes()
    check(hashlib.sha256(data).hexdigest() == summary["log_sha256"], "log_sha256")
    check((path / "exit.txt").read_text().strip() == "0" and b"test result: ok. 1 passed;" in data,
          "test_failed_or_incomplete")
    raw = defaultdict(list)
    for line in data.decode(errors="replace").splitlines():
        key, sep, value = line.strip().partition("=")
        if sep and key != "point":
            raw[key].append(tuple(value.split(",")))
    case = values(summary, "scene link seed") + (str(summary["trace"]).lower(),)
    for key, expected in (("case", case), ("session", values(summary, SESSION)),
                          ("window", values(summary, "start_us end_us"))):
        check(raw[key] == [tuple(map(str, expected))], "log: " + key)
    return raw


def inventory(directory, summary, raw):
    sources = list(rows(directory, "sources", SOURCE))
    changes = 240 if summary["scene"] == "Motion" else OPS
    check(len(sources) == changes + 1 == summary["changes"] + 1, "source inventory")
    plan = []
    for i, row in enumerate(sources):
        item = values(row, SOURCE)
        check(row["source"] == i and re.fullmatch("SHA256:" + SHA, row["sha256"]),
              f"source {i}: order or digest")
        check(0 <= row["op"] <= OPS and (row["op"] == 0) == (i == 0), f"source {i}: op")
        plan.append(item)
    check(raw["source"] == [tuple(map(str, item)) for item in plan], "log: source")
    return sources, plan


def shown(directory, sources, raw):
    frames = {}
    first = {}
    previous = -1
    at = -1
    for i, frame in enumerate(rows(directory, "frames", SHOWN + " occurrence op subframe"), 1):
        src, occurrence = values(frame, "source occurrence")
        check(previous <= src < len(sources) and frame["shown_us"] >= at, f"frame {i}: order")
        previous, at = src, frame["shown_us"]
        check(frame["frame"] == i and frame["ready"] == 1 and min(values(frame, "width height")) > 0,
              f"frame {i}: display")
        source = sources[src]
        check(values(source, "op subframe") == values(frame, "op subframe")
              and int(source["picked_us"]) <= at, f"frame {i}: source")
        check((src, occurrence) not in frames and (not occurrence or (src, occurrence - 1) in frames),
              f"frame {i}: occurrence")
        frames[src, occurrence] = frame
        if not occurrence:
            check((int(source["first_frame"]), int(source["first_us"]), finite(source["first_db"]))
                  == (i, at, frame["db"]), f"source {src}: first frame")
            first.setdefault(frame["op"], frame)
    for frame, record in zip(frames.values(), raw["shown"], strict=True):
        check(tuple(map(str, values(frame, SHOWN)[:-1])) == record[:-1]
              and frame["db"] == finite(record[-1]), f"log: frame {frame['frame']}")
    return frames, first


def operations(directory, sources, first, raw):
    fields = ("op input_seq offset_us injected_us first_planned_source source subframe frame "
              "shown_us psnr_db to_pixel_us drawn_us picked_us")
    ops = list(rows(directory, "operations", fields))
    check(len(ops) == OPS, "operation count")
    planned = {}
    for source in sources:
        planned.setdefault(source["op"], source["source"])
    previous = -1
    for i, op in enumerate(ops, 1):
        check(values(op, "op input_seq first_planned_source") == (i, i - 1, planned[i]),
              f"op {i}: order or plan")
        check(values(op, "source subframe frame shown_us psnr_db")
              == values(first[i], "source subframe frame shown_us db"), f"op {i}: first pixel")
        source = sources[op["source"]]
        check(values(op, "drawn_us picked_us") == (int(source["drawn_us"]), int(source["picked_us"])),
              f"op {i}: sampling")
        sent, injected, drawn, picked, at = values(op, "offset_us injected_us drawn_us picked_us shown_us")
        # 夹具分别截断绝对时刻和持续时间，二者至多差一微秒。
        check(previous < sent <= injected <= drawn <= picked <= at
              and at - sent - op["to_pixel_us"] in (0, 1), f"op {i}: clock")
        previous = sent
    for key, keys in (("first", "op source frame to_pixel_us"), ("sent", "op offset_us"),
                      ("injected", "op injected_us")):
        check(raw[key] == [tuple(map(str, values(op, keys))) for op in ops], "log: " + key)
    return ops


def gaps(seq):
    intervals = [b - a for a, b in zip(seq, seq[1:])]
    return max(intervals), sum(x > 200_000 for x in intervals)


def metrics(ops, frames, summary):
    waits = sorted(op["to_pixel_us"] for op in ops)
    active = [f["shown_us"] for (src, occ), f in frames.items() if src and not occ]
    gap, freezes = gaps([op["shown_us"] for op in ops])
    change_gap, change_freezes = gaps(active)
    result = dict(delivered=len(frames), changed_shown=len(active), p95_us=waits[68],
                  late=sum(t > LIMIT for t in waits), op_gap_us=gap, op_freezes=freezes,
                  change_gap_us=change_gap, change_freezes=change_freezes)
    for key, db in (("op", sorted(op["psnr_db"] for op in ops)),
                    ("frame", sorted(f["db"] for f in frames.values()))):
        result[key + "s_lt43"] = sum(x < 43 for x in db)
        result["op_p10_db" if key == "op" else "p10_db"] = db[(len(db) - 1) // 10]
    for key, value in result.items():
        check(summary[key] == value, f"summary: {key}")
    result.update(max_us=waits[-1])
    for key in ("rtt_us", "media_bytes", "up_bytes", "down_bytes"):
        result[key] = summary[key]
    return result


def load(path):
    directory = path / "evidence"
    s = read_json(directory / "summary.json")
    check(s["errors"] == [] and s["missing"] == [], f"errors={s['errors']} missing={s['missing']}")
    check(s["sent"] == s["matched"] == OPS and values(s, "unacked expired bad corrupt unreadable")
          == (0, 0, 0, 0, 0), "delivery")
    check(type(s["trace"]) is bool and 35_000 <= s["rtt_us"] <= 45_000, "trace or RTT")
    check(all(type(v) is int and v >= 0 for v in values(s, SESSION)), "session counters")
    meta = read_json(path / "run.json")
    check(re.fullmatch(SHA, meta["sha256"]), "build sha256")
    check(type(s["end_us"]) is int and 0 <= s["start_us"] < s["end_us"], "window")
    check(isinstance(meta.get("experimental", {}), dict), "experimental flags")
    check(meta["mode"] in ("auto", "h264") and meta["env"]["PEERDESK_LOSSLESS_INPUT"]
          == ("auto" if meta["mode"] == "auto" else "0"), "lossless mode")
    for key in ("scene", "link", "seed"):
        check(meta["env"]["PEERDESK_CROSS_" + key.upper()] == str(s[key]).lower(), key)
    raw = verify_log(path, s)
    sources, plan = inventory(directory, s, raw)
    frames, first = shown(directory, sources, raw)
    ops = operations(directory, sources, first, raw)
    result = metrics(ops, frames, s)
    result.update(sha256=meta["sha256"], start_utc=meta["start_utc"], log_sha256=s["log_sha256"],
                  experimental=meta.get("experimental", {}), trace=s["trace"], end_us=s["end_us"],
                  scene=s["scene"], link=s["link"], seed=s["seed"], mode=meta["mode"])
    return result, (meta["env"], meta["mode"], plan), ops, frames


def compare(a, b):
    left, context, before, fa = a
    right, other, after, fb = b
    check(context == other and left["trace"] == right["trace"], "input, mode, network or trace mismatch")
    regressions = [k for k in COSTS.split() if right[k] > left[k]]
    regressions += [k for k in QUALITY.split() if right[k] < left[k]]
    diff = defaultdict(list)
    for x, y in zip(before, after, strict=True):
        i = x["op"]
        check(x["source"] == y["source"], f"op {i}: different source")
        if y["psnr_db"] < x["psnr_db"]:
            diff["lower_ops"].append(i)
        if y["to_pixel_us"] > x["to_pixel_us"]:
            diff["slower"].append(i)
    for key, x in fa.items():
        y = fb.get(key)
        if not y:
            diff["lost_frames"].append(key)
        elif values(x, "width height") != values(y, "width height"):
            diff["resized"].append(key)
        elif y["db"] < x["db"]:
            diff["lower_frames"].append(key)
    regressions += [key for key in diff if key != "slower"]
    return dict(regressions=regressions, differences=dict(diff),
                improved=right["p95_us"] < left["p95_us"],
                target=right["p95_us"] <= LIMIT and right["late"] <= 3)


def pair_status(pair, isolated, baseline):
    a, b = pair["A"], pair["B"]
    check(not baseline or a["sha256"] == baseline, "baseline sha256")
    flags = a["experimental"], b["experimental"]
    if flags[0] != flags[1]:
        check(flags[0].keys() == flags[1].keys(), "different experimental flags")
        changes = [(value, flags[1][key]) for key, value in flags[0].items()
                   if value != flags[1][key]]
        check(changes == [("0", "1")], "expected a single 0 to 1 toggle")
    if a["trace"] or not isolated or not baseline:
        return "diagnostic"
    if a["sha256"] == b["sha256"] and flags[0] == flags[1]:
        return "diagnostic"
    if pair["target"] and pair["improved"] and not pair["regressions"]:
        return "passed"
    return "failed"


def chronology(pair, previous):
    runs = sorted("AB", key=lambda side: pair[side]["start_utc"])
    for side in runs:
        run = pair[side]
        start = datetime.strptime(run["start_utc"], "%Y-%m-%dT%H:%M:%SZ")
        # 起始时刻仅有秒精度，已知窗口结束时刻可排除确定重叠的轮次。
        check(previous is None or previous < start + timedelta(seconds=1), "run order or overlap")
        previous = start + timedelta(microseconds=run["end_us"])
    pair["order"] = "".join(runs)
    return previous


def evaluate(paths, *, isolated=False, baseline=None):
    pairs = []
    frozen = None
    seen = set()
    previous = None
    order = None
    for path in paths:
        pair = dict(path=str(path), status="invalid", errors=[])
        pairs.append(pair)
        loaded = []
        for side in "AB":
            try:
                run = load(path / side)
                pair[side] = run[0]
                loaded.append(run)
            except (OSError, ValueError, KeyError, TypeError, csv.Error) as error:
                pair["errors"].append(f"{side}: {error}")
        if pair["errors"]:
            continue
        try:
            pair.update(compare(*loaded))
            a, b = pair["A"], pair["B"]
            hashes = {a["log_sha256"], b["log_sha256"]}
            check(len(hashes) == 2 and not hashes & seen, "duplicate run")
            seen.update(hashes)
            previous = chronology(pair, previous)
            check(pair["order"] != order, "not alternating AB/BA")
            order = pair["order"]
            identity = (loaded[0][1], [(r["sha256"], r["experimental"]) for r in (a, b)])
            if frozen is None:
                frozen = identity
            check(frozen == identity, "different builds, options or inputs across pairs")
            pair["status"] = pair_status(pair, isolated, baseline)
        except (ValueError, KeyError, TypeError, OverflowError) as error:
            pair["errors"].append(str(error))
    passed = sum(p["status"] == "passed" for p in pairs)
    return dict(isolated=isolated, baseline=baseline, pairs=pairs, passed=passed,
                scene_pass=passed == len(pairs) and passed >= 5)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("paths", nargs="+", type=Path)
    parser.add_argument("--isolated", action="store_true", help="确认所有轮次均独占回环")
    parser.add_argument("--baseline", help="冻结对照可执行文件的 SHA256")
    report = evaluate(**vars(parser.parse_args()))
    print(json.dumps(report, ensure_ascii=False, indent=2, allow_nan=False))
    return 0 if report["scene_pass"] else 2


if __name__ == "__main__":
    raise SystemExit(main())
