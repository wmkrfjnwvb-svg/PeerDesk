"""在隔离的 1f0eab2 离线构建上复跑；不用产品二进制或打包目录。"""

import os
import subprocess
import sys
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

import audit
import cross
import service
import timeline

HERE = Path(__file__).resolve().parent


def environment(order):
    env = dict(os.environ, PD_TEST_ORDER=order)
    env.pop("PD_AUDIT_QUEUE", None)
    env.pop("AUDIT_CURSOR", None)
    return env


def trial(binary, root, order):
    dest = root / (order + ".csv")
    subprocess.run(
        [
            binary / "batch",
            "--temporal",
            "--jobs",
            "4",
            "--out",
            dest,
            *cross.WORLDS.values(),
        ],
        env=environment(order),
        check=True,
    )
    audit.equal(audit.load(HERE / dest.name), audit.load(dest))


def trace(binary, root, order, seed):
    env = environment(order.removeprefix("swap-"))
    if order.startswith("swap-"):
        own, other = (3437, 22346) if order == "swap-front" else (22346, 3437)
        env["PD_AUDIT_QUEUE"] = f"{timeline.ADMISSION},{other}"
    folder = root / order
    folder.mkdir(exist_ok=True)
    result = subprocess.run(
        [
            binary / "trace",
            "--temporal",
            "--encode",
            "--departures",
            cross.WORLDS[seed],
            folder / f"s{seed}",
        ],
        env=env,
        check=True,
        capture_output=True,
        text=True,
    )
    if order.startswith("swap-"):
        dest = root / (order + ".csv")
        subprocess.run(
            [
                binary / "batch",
                "--temporal",
                "--jobs",
                "1",
                "--out",
                dest,
                cross.WORLDS[seed],
            ],
            env=env,
            check=True,
        )
        audit.equal(audit.load(HERE / dest.name), audit.load(dest))
        rows = [
            line for line in result.stderr.splitlines() if line.startswith("audit ")
        ]
        audit.require(
            rows == [f"audit {timeline.ADMISSION} {own} -> {other}"] * 2,
            "必须同时对齐预算预览和实际开编",
        )


def check(output):
    for name in ("front-cross", "rs-cross"):
        path = output / "cross" / (name + ".csv")
        audit.equal(audit.load(HERE / path.name), audit.load(path))
    for folder, names in (
        ("cross", ["draws"]),
        ("proof", ["first", "prefix", "swap"]),
        ("estimate", ["service", "exceptions", "misses"]),
    ):
        for name in names:
            file = output / folder / (name + ".csv")
            audit.require(
                file.read_bytes() == (HERE / file.name).read_bytes(), str(file)
            )


def reproduce(binary, root):
    root.mkdir()
    for order in ("front", "rs", "data"):
        trial(binary, root, order)
    jobs = [
        (binary, root, order, seed)
        for order, seeds in (
            ("front", cross.WORLDS),
            ("rs", cross.SEEDS),
            ("data", [8]),
            ("swap-front", [8]),
            ("swap-rs", [8]),
        )
        for seed in seeds
    ]
    with ThreadPoolExecutor(max_workers=4) as pool:
        list(pool.map(lambda job: trace(*job), jobs))
    front = root / "front"
    cross.run(binary / "batch", front, root / "rs", root / "cross")
    timeline.audit(front, root, root / "proof")
    service.run(front, root / "rs", root / "estimate")
    check(root)


if __name__ == "__main__":
    reproduce(*map(Path, sys.argv[1:]))
