"""One-command offline replay, plus paired simulations when --batch is supplied."""
import argparse
import json
import subprocess
from pathlib import Path
import sys

from real import replay
import run


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--out", type=Path, required=True)
    cli.add_argument("--trace", required=True, type=Path)
    mode = cli.add_mutually_exclusive_group()
    mode.add_argument("--batch", type=Path, help="build to compare with the archived v1 results")
    mode.add_argument("--frozen", action="store_true", help="recompute the archived comparison only")
    cli.add_argument("--revision", help="revision built into --batch")
    args = cli.parse_args()
    if args.batch and not args.revision:
        cli.error("specify the source revision of --batch")
    args.out.mkdir(parents=True)
    baseline = replay.DATA / "real"
    code = replay.main(["--trace", str(args.trace), "--reference", str(baseline / "sender.csv"),
                        "--out", str(args.out / "real")])
    result = json.loads((args.out / "real/summary.json").read_text())
    status = dict(integrity=result["integrity"], pacing_regression=result["pacing_regression"],
                  actual_motion_30fps="unknown", actual_quality_vs_v1="unknown")
    for path in ("receiver/sessions.csv", "text/issues.csv"):
        replay.check(replay.sha(args.out / "real" / path) == replay.sha(baseline / path),
                     "historical metrics differ: " + path)
    if args.frozen or args.batch:
        sim = replay.restore(replay.DATA, args.out, "sim")
        replay.verify(replay.DATA, sim, "sim")
        for suite in ("history", "stress"):
            saved = json.loads((replay.DATA / suite / "run.json").read_text())
            options = ["--suite", suite, "--baseline-archive", str(sim / suite / "baseline"),
                       "--baseline-id", saved["baseline"]["source"], "--out", str(args.out / suite)]
            if args.batch:
                options += ["--candidate", str(args.batch), "--candidate-id", args.revision]
            else:
                options += ["--candidate-archive", str(sim / suite / "candidate"),
                            "--candidate-id", saved["candidate"]["source"]]
            code |= run.main(options)
            report = args.out / suite / "report/summary.json"
            if args.frozen:
                replay.check(replay.sha(report) == replay.sha(replay.DATA / suite / "report/summary.json"),
                             "frozen summary differs: " + suite)
            scores = json.loads(report.read_text())
            metrics = scores["candidate"]
            duration = metrics["steady_window_us"]
            violated = (metrics["steady_eq30_us"] != duration or
                        (metrics["steady_max_gap_us"] or 0) > scores["steady_gap_limit_us"])
            steady = ("fail" if violated and duration else "unknown" if
                      not duration or metrics["steady_insufficient"] else "pass")
            status[suite] = dict(regression=scores["gate"], steady_30fps=steady,
                                 eq30_pct=metrics["steady_eq30_pct"],
                                 insufficient=metrics["steady_insufficient"])
            code |= int(steady != "pass")
    (args.out / "status.json").write_text(json.dumps(status, indent=2) + "\n")
    print(json.dumps(status))
    return code


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (OSError, ValueError, KeyError, subprocess.CalledProcessError) as error:
        print(f"invalid replay: {error}", file=sys.stderr)
        sys.exit(2)
