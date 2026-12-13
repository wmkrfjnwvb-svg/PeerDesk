#!/usr/bin/env python3
"""复用原始回放的时钟，生成刚清晰或即将回落时改变桌面的 H.264 反例。"""

import argparse
import csv
import gzip
from pathlib import Path
import subprocess
import sys
import tempfile

SCRIPTS = Path(__file__).resolve().parent
E2E = SCRIPTS.parent / "crates/e2e"
ARCHIVE = E2E / "bench/mmsys-startup/observations/replay-4fc78650"
CONTROL = "b506c677f5db9cba"
ACTIONS = ("scrolling", "dragging", "switching")


def original_worlds(tmp):
    control = Path(tmp) / "control"
    subprocess.run([
        sys.executable, "-I", SCRIPTS / "mmsys_worlds.py",
        "--catalog", E2E / "traces/mmsys24/dev", "--cases", "ms24-09002",
        "--out", control, "--workload", "startup", "--rtt-ms", "180",
        "--sizes", "1440x900", "--seconds", "10", "--fps", "30", "--encode-us", "150000",
    ], check=True)
    path, = control.glob("*.world")
    sources = {p.stem: p for p in sorted((ARCHIVE / "drops").glob("*.world"))}
    sources["8db36a7beb3656ac"] = ARCHIVE / "8db36a7beb3656ac.world"
    sources[CONTROL] = path
    return sources


def archive_events(sources):
    events = {key: [] for key in sources}
    with (ARCHIVE / "q0635-frames.csv").open() as q, gzip.open(
            ARCHIVE / "extra-frames.csv.gz", "rt") as extra:
        for stream in (q, extra):
            for row in csv.DictReader(stream):
                key = row["world_hash"]
                if key in events:
                    events[key].append((int(row["shown_us"]), float(row["luma_psnr_db"])))
    return events


def triggers(key, events, tick):
    first = next(i for i, (_, db) in enumerate(events) if db >= 36)
    clear = events[first][0]
    yield "first36-next-frame", clear, clear // tick + 1
    drop = next((t for t, db in events[first + 1:] if db < 36), None)
    if (drop is None) != (key == CONTROL):
        raise ValueError(f"{key} 归档与七例一对照不符")
    if drop is not None:
        yield "pre-drop-frame", drop, (drop - 1) // tick


def insert_motion(lines, name, action, start, duration, total):
    phases = [f"phase.0 action=idle frames={start}", f"phase.1 action={action} frames={duration}"]
    tail = total - start - duration
    if tail:
        phases.append(f"phase.2 action=idle frames={tail}")
    for line in lines:
        if line.startswith("name "):
            yield f"name {name}"
        elif line.startswith("phases "):
            yield f"phases {len(phases)}"
            yield from phases
        elif not line.startswith("phase."):
            yield line


def windows(start, total, fps, observe_tail, shift_actions):
    duration = min(fps, total - start)
    if (observe_tail or shift_actions) and duration == fps:
        return
    if shift_actions:
        # 保留首次归档的文件身份。诊断窗口敏感性，不能充当独立留出集。
        for offset in (-4, -2, 2, 4):
            new_start = start + offset
            if not 0 < new_start < total:
                raise ValueError("移动后的操作起点超出会话")
            suffix = ("m" if offset < 0 else "p") + str(abs(offset))
            yield new_start, total - new_start, total, "-holdout-" + suffix
    elif observe_tail:
        yield start, duration, total + 3 * fps, "-observe3s"
    else:
        yield start, duration, total, ""


def variants(out, key, path, events, observe_tail, shift_actions):
    lines = path.read_text(encoding="utf-8").splitlines()
    fields = dict(line.split(" ", 1) for line in lines if " " in line)
    if (fields["phases"], fields["codec"], fields["phase.0"]) != ("1", "h264", "action=idle frames=300"):
        raise ValueError(f"{path} 需要单段静止 H.264 桌面")
    original = fields["name"]
    case = original.split("-startup-")[0].replace("synthetic-q-", "q")
    fps = int(fields["fps"])
    total = int(fields["phase.0"].split("=")[-1])
    for trigger, time, start in triggers(key, events, 1_000_000 // fps):
        if not 0 < start < total:
            raise ValueError(f"{key} 动作超出原场景时限")
        for first, duration, length, suffix in windows(start, total, fps, observe_tail, shift_actions):
            for action in ACTIONS:
                name = f"{original}-{trigger}-{action}{suffix}"
                filename = f"{name}.world" if shift_actions else f"{case}__{trigger}__{action}.world"
                new = insert_motion(lines, name, action, first, duration, length)
                (out / filename).write_text("\n".join(new) + "\n", encoding="utf-8")
                yield filename, key, trigger, time, first, action, duration


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("out", type=Path, help="新目录")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--shift-actions", action="store_true",
                      help="保持结束时刻不变，移动 6 个截断用例的操作起点，分别提前和延后 2、4 拍")
    mode.add_argument("--observe-tail", action="store_true",
                        help="只生成 6 个截断用例，保持动作与最后链路参数，追加 3 秒静止观察")
    args = parser.parse_args()
    out = args.out
    if out.exists():
        parser.error(f"目录已存在 {out}")
    with tempfile.TemporaryDirectory() as tmp:
        sources = original_worlds(tmp)
        events = archive_events(sources)
        out.mkdir(parents=True)
        with (out / "manifest.csv").open("x", newline="", encoding="utf-8") as f:
            writer = csv.writer(f)
            writer.writerow("file original_hash trigger trigger_us start_frame action action_frames".split())
            for key, path in sources.items():
                writer.writerows(variants(out, key, path, events[key], args.observe_tail, args.shift_actions))


if __name__ == "__main__":
    main()
