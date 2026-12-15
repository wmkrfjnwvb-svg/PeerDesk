"""按原片的首个真实出队批次，检查测量模块使用的节奏。仅用于离线实验。"""

import os
import subprocess
import sys
from pathlib import Path

from audit import equal, load, lost, require
from cross import WORLDS, save
from service import assess
from timeline import Trace, read

HERE = Path(__file__).resolve().parent
ARCHIVE = HERE / "dispatch"
WHEN = 24_499_755


def samples(root):
    for seed in range(1, 13):
        directory = root / f"s{seed}"
        first = {}
        for p in read(directory / "pacing.csv"):
            if p["kind"] == "original":
                first.setdefault(p["frame"], p)
        for measure in read(directory / "measures.csv"):
            if (
                measure["probe"] != "false"
                or measure["send_us"] != "0"
                or measure["verdict"] != "AtLeast"
            ):
                continue
            packet = first[measure["id"]]
            yield {
                "seed": seed,
                "frame": measure["id"],
                "seq": packet["seq"],
                "sent_us": packet["at_us"],
                "measured_us": measure["at_us"],
                "dispatch_bps": int(packet["rate_bps"]) // 8 * 8,
                "used_bps": int(measure["pace_bytes_per_s"]) * 8,
                "sample_bps": int(measure["sample_bps"]),
                "before_bps": int(measure["capacity_before_bps"]),
                "after_bps": int(measure["capacity_after_bps"]),
            }


def check_samples(rows):
    inconsistent = [r for r in rows if r["dispatch_bps"] != r["used_bps"]]
    over = [r for r in rows if r["sample_bps"] > r["dispatch_bps"]]
    raised = [
        r for r in rows if r["after_bps"] > max(r["before_bps"], r["dispatch_bps"])
    ]
    require(
        [len(rows), len(inconsistent), len(over), len(raised)] == [435, 420, 63, 53],
        "首批次节奏差异发生变化",
    )
    return raised


def single(trace):
    (measure,) = [
        m
        for m in read(trace.folder / "measures.csv")
        if m["id"] == "392" and m["probe"] == "false"
    ]
    frame = trace.capture(24699753)
    (cost,) = [r for r in assess(trace) if r["frame"] == "398"]
    return {
        "first_pace_bps": trace.sent[4027]["rate_bps"],
        "pace_bytes_per_s": measure["pace_bytes_per_s"],
        "sample_bps": measure["sample_bps"],
        "capacity_bps": measure["capacity_after_bps"],
        "target_bps": measure["rate_after_bps"],
        "budget_398": frame["encoder_budget_bytes"],
        "bytes_398": frame["payload_bytes"],
        "observed_398_us": cost["measured"],
        "prediction_398_us": cost["anchored"],
        "true_398_us": cost["truth"],
    }


def extract(front, experiment, output):
    output.mkdir()
    rows = list(samples(front))
    check_samples(rows)
    save(output / "batches.csv", rows)
    before = Trace(front / "s11", 11)
    after = Trace(experiment / "s11-392", 11)
    left, right = next((a, b) for a, b in zip(before.sent, after.sent) if a != b)
    require(
        left["seq"] == right["seq"] == "4047"
        and left["at_us"] == right["at_us"] == "24599754",
        "出队首差已改变",
    )
    for field, seq in (("wire_bytes", "4093"), ("kind", "4127"), ("frame", "4128")):
        changed = next(
            a for a, b in zip(before.sent, after.sent) if a[field] != b[field]
        )
        require(changed["seq"] == seq, f"{field} 首差变化")
    loss = next(
        a
        for a, b in zip(before.sent, after.sent)
        if (a["seq"] in before.arrive) != (b["seq"] in after.arrive)
    )
    require(loss["seq"] == "4128", "首个丢失差异变化")
    save(
        output / "effect.csv",
        [
            dict(case=label, **single(t))
            for label, t in (("before", before), ("after", after))
        ],
    )


def verify(data):
    rows = [{k: int(v) for k, v in r.items()} for r in read(data / "batches.csv")]
    check_samples(rows)
    before, after = read(data / "effect.csv")
    require(
        before["first_pace_bps"] == after["first_pace_bps"] == "16578087",
        "指定批次的发送上限变化",
    )
    require(
        int(after["pace_bytes_per_s"]) == int(after["first_pace_bps"]) // 8,
        "节奏没有与出队批次对齐",
    )
    require(
        before["sample_bps"] == "18356480" and after["sample_bps"] == "16578080",
        "测量上限没有复现",
    )
    reference = load(HERE / "front.csv")
    for name in ("single", "all"):
        rows = load(data / (name + ".csv"))
        expected = {
            k: r for k, r in reference.items() if name == "all" or r["seed"] == "11"
        }
        require(rows.keys() == expected.keys(), "实验世界不符")
        scores = (len(lost(expected, rows)), len(lost(rows, expected)))
        require(
            scores == {"single": (6, 4), "all": (95, 120)}[name], "退步或改善数量变化"
        )
        print(name, "相对原顺序退步、改善", *scores)


def run(binary, front, output):
    output.mkdir()
    for name, setting, worlds in (
        ("single", str(WHEN), [WORLDS[11]]),
        ("all", "all", list(WORLDS.values())),
    ):
        path = output / (name + ".csv")
        subprocess.run(
            [binary / "batch", "--temporal", "--jobs", "4", "--out", path, *worlds],
            env=dict(os.environ, PD_AUDIT_PACE=setting),
            check=True,
        )
        equal(load(ARCHIVE / path.name), load(path))
    subprocess.run(
        [
            binary / "trace",
            "--temporal",
            "--encode",
            "--departures",
            WORLDS[11],
            output / "s11-392",
        ],
        env=dict(os.environ, PD_AUDIT_PACE=str(WHEN)),
        check=True,
    )
    extract(front, output, output / "proof")
    for path in (output / "proof").glob("*.csv"):
        require(path.read_bytes() == (ARCHIVE / path.name).read_bytes(), str(path))


if __name__ == "__main__":
    if len(sys.argv) > 1:
        run(*map(Path, sys.argv[1:]))
    verify(ARCHIVE)
