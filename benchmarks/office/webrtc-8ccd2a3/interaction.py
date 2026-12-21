"""Inspect the first motion interval from the archived 60 Hz office profiles.

Run with the unpacked evidence root followed by arm labels. Timing is derived
from issued actions and recognized pixels. A replacement can be unrecognizable.
"""
import csv
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
from compare_playout import parse, read, p95


def inspect(folder):
    first_pixel, first_replace, all_visible = [], [], []
    count = timely = replaced = unreadable = last_seen = tails = tails_ok = fresh = 0
    settled_checks = current_ok = digits_ok = complete = 0
    for phase in range(16):
        path = folder / f"phase-{phase:02}"
        lines = (path / "timing.txt").read_text().splitlines()
        m = next(parse(r) for r in lines if r.startswith("motion index=0 "))
        start, end = int(m["start_us"]), int(m["end_us"])
        reply = next(parse(r) for r in lines if r.startswith("responses "))
        deadline = int(reply["d_budget_us"]) + int(reply["unloaded_r_us"])
        if deadline != 93334:
            raise ValueError("Unexpected deadline")
        last_seen += m["last_visible_us"] != "NA"
        for r in (parse(r) for r in lines if r.startswith("tail ")):
            tails += 1
            tails_ok += r["timely"] == "pass"
        slots = [s for s in read(path / "slots.csv", ",")
                 if start <= int(s["at_us"]) < end and s["replaced"] == "1"]
        replaced += len(slots)
        unreadable += sum(not s["scene"] for s in slots)
        fresh += sum(s["fresh"] == "1" for s in slots)
        if slots:
            first_replace.append(int(slots[0]["at_us"]) - start)
        actions = [parse(r) for r in lines if r.startswith("action ")]
        moving = [a for a in actions if start <= int(a["issued_us"]) < end]
        count += len(moving)
        visible = [a for a in moving if a["visible_us"] != "NA"]
        if visible:
            first_pixel.append(min(int(a["visible_us"]) for a in visible) - start)
        for a in visible:
            latency = int(a["visible_us"]) - int(a["issued_us"])
            all_visible.append(latency)
            timely += latency <= deadline
        if (path / "display.csv").exists():
            # Last actual display interval before each subsequent change.
            # Exclude the end of the test, where no later input followed.
            previous = None
            for r in read(path / "display.csv", ","):
                if previous and r["expected"] != previous["expected"]:
                    age = int(previous["elapsed_us"]) + int(previous["held_us"])
                    if 200000 <= age < 3000000:
                        settled_checks += 1
                        current = previous["status"] == "current"
                        current_ok += current
                        digits_ok += current and previous["critical_errors"] == "0"
                        complete += current and previous["edits"] == "0"
                if int(r["held_us"]) > 0:
                    previous = r
    def percentile(values):
        return p95(values) if values else "NA"
    return dict(first_replace_phases=len(first_replace), first_replace_p95_us=percentile(first_replace),
                first_recognized_phases=len(first_pixel), first_recognized_p95_us=percentile(first_pixel),
                issued=count, visible=len(all_visible), timely=timely, visible_p95_us=percentile(all_visible),
                replaced=replaced, unidentified=unreadable, fresh_replacements=fresh,
                motion_last_seen=last_seen, stable_tail_timely=tails_ok, stable_tails=tails,
                pauses_before_change=settled_checks, current_before_change=current_ok,
                digits_exact_before_change=digits_ok, text_exact_before_change=complete)


def main():
    root = Path(sys.argv[1])
    results = []
    for arm in sys.argv[2:]:
        for key in ["brief-marker", "gap-marker", "low-marker", "brief-text"]:
            parent = "office2-early-" if key == "brief-marker" else "focus5-"
            folder = root / (parent + arm.lower()) / key
            results.append(dict(arm=arm, profile=key, **inspect(folder)))
    table = csv.DictWriter(sys.stdout, results[0], delimiter="\t", lineterminator="\n")
    table.writeheader()
    table.writerows(results)


if __name__ == "__main__":
    main()
