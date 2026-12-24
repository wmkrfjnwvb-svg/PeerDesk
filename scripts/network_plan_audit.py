"""Audit paired desktop_metrics and trace --departures recordings offline.

Usage: python3 scripts/network_plan_audit.py METRICS_DIR TRACE_DIR OUTPUT_DIR
METRICS_DIR has results.csv and one subdirectory per case. TRACE_DIR may
cover a subset. Each matching directory has opportunities.csv and frames.csv.
A capture covering several changes counts once for frame metrics, and once
per change for response metrics. No physical input or display is simulated.
"""
import argparse
from bisect import bisect_right
import csv
from pathlib import Path

from frame_quality import evaluate


def read(path):
    with path.open(encoding="utf-8-sig", newline="") as f:
        return list(csv.DictReader(f))


def save(path, rows):
    if not rows:
        return
    with path.open("w", encoding="utf-8", newline="") as f:
        writer = csv.DictWriter(f, fieldnames=list(rows[0]))
        writer.writeheader()
        writer.writerows(rows)


def response_rows(events, rows):
    """Join on the first valid display that covers each source, even for equal timestamps."""
    by_time = {}
    starts = []
    for event in events:
        if event["event"] == "source":
            starts.append(int(event["at_us"]))
        elif event["event"] == "shown":
            version = bisect_right(starts, int(event["captured_us"]))
            if version == int(event["captured_source"]):
                by_time.setdefault(int(event["at_us"]), []).append(event)
    for change in rows:
        when = change["covered_us"]
        if when is None:
            yield dict(source=change["source"], start_us=change["start_us"],
                       covered_us=None, frame=None, pre_capture_us=None,
                       after_capture_us=None, response_us=None)
            continue
        frame = next((f for f in by_time.get(when, [])
                      if int(f["captured_source"]) >= change["source"]), None)
        if frame is None:
            raise ValueError("missing covering frame")
        captured = int(frame["captured_us"])
        if not change["start_us"] <= captured <= when:
            raise ValueError("non-causal source to display mapping")
        yield dict(source=change["source"], start_us=change["start_us"],
                   covered_us=when, frame=int(frame["frame_id"]),
                   pre_capture_us=captured-change["start_us"],
                   after_capture_us=when-captured, response_us=change["wait_us"])


def trace_rows(trace_dir, events, attempts):
    encoded = read(trace_dir / "frames.csv")
    by_frame = {int(f["frame_id"]): f for f in encoded}
    if len(by_frame) != len(encoded):
        raise ValueError("expected a single session per trace")
    sources = [e["at_us"] for e in events if e["event"] == "source"]
    if sources != [a["at_us"] for a in attempts if a["source_changed"] == "true"]:
        raise ValueError(f"source clock mismatch in {trace_dir}")
    # Never pair different builds or different clocks solely by file name.
    for event in events:
        if event["event"] != "shown":
            continue
        f = by_frame.get(int(event["frame_id"]))
        if (not f or f["captured_us"] != event["captured_us"] or f["shown_us"] != event["at_us"]
                or f["luma_psnr_db"] != event["luma_psnr_db"]):
            raise ValueError(f"unmatched capture/display in {trace_dir}")
    by_capture = {int(f["captured_us"]): f for f in encoded}
    if len(by_capture) != len(encoded):
        raise ValueError("ambiguous capture timestamp")
    yield from forecast(attempts, by_capture)


def forecast(attempts, by_capture):
    """Offline sensitivity test, not a live policy.

    Compare the original quote with the last completed static payload in the
    same uninterrupted run, expiring after 0.5s. Only score non-key outputs
    without loss reports. The payload itself excludes parity and retransmits.
    """
    previous = None
    last = -1
    for a in attempts:
        now = int(a["at_us"])
        if now < last:
            raise ValueError("attempt clock reversed")
        last = now
        if (a["source_changed"] == "true" or a["pending_change"] == "true"
                or any(a[k] == "true" for k in ("loss_notice", "view_change", "restore_native"))):
            previous = None
        if a["decision"] != "start":
            continue
        frame = by_capture.get(now)
        if not frame or not optional_request(a) or frame["key"] != "false" or frame["lost_ids"]:
            previous = None
            continue
        quote = int(frame["budget_bytes"])
        # Previous cost is visible only after encode completion. Never peek at
        # current actual size, send time, receipt or quality to issue a warning.
        history = None
        if previous and 0 <= now - int(previous["encoded_us"]) <= 500_000:
            history = int(previous["payload_bytes"])
        prediction = max(quote, history or 0)
        previous = frame
        used, limit = window(a)
        headroom = max(0, limit-used)
        cost = int(frame["payload_bytes"])
        yield dict(at_us=int(a["at_us"]), frame=frame["frame_id"],
                   payload_bytes=cost, budget_bytes=quote, previous_payload=history,
                   quote_warn=int(quote > headroom), history_warn=int(prediction > headroom),
                   prior_in_flight=used, limit=limit,
                   payload_over_headroom=int(cost > headroom),
                   queued_us=a["local_queue_us"], observed_queue_us=a["observed_queue_us"],
                   service_bps=a["service_bps"], quote_bps=a["quote_bps"],
                   pacing_bps=a["pacing_bps"], rate_age_us=a["rate_age_us"])


def optional_request(attempt):
    return attempt["encoder_request"] == "true" and all(
        attempt[k] == "false" for k in ("pending_change", "loss_notice", "view_change", "restore_native")
    )


def window(attempt):
    used = int(attempt["recent_bytes"]) + int(attempt["reference_reserve"])
    limit = max(int(attempt["rate_window_bytes"]), int(attempt["frame_floor_bytes"]))
    return used, limit


def pending_checks(attempts):
    version = 0
    for a in attempts:
        version += int(a["source_changed"] == "true")
        if a["pending_change"] != "true" or version < 2:
            continue
        used, limit = window(a)
        queued = sum(int(a[k]) for k in ("queued_original", "queued_parity", "queued_repair"))
        if queued != int(a["queued_bytes"]):
            raise ValueError("queued bytes mismatch")
        if (int(a["local_queue_us"]) > int(a["local_limit_us"])) != (a["pacer_busy"] == "true"):
            raise ValueError("queue occupancy mismatch")
        yield dict(at_us=a["at_us"], age_us=a["change_age_us"], decision=a["decision"],
                   encoding=a["encoding"], due=a["due"], pacer_busy=a["pacer_busy"],
                   used=used, limit=limit, excess_bytes=max(0, used-limit),
                   empty=int(queued == 0 and int(a["queued_probe"]) == 0),
                   local_queue_us=a["local_queue_us"], observed_queue_us=a["observed_queue_us"])


def held_rows(trace):
    """A complete frame may still wait for its reference. Only attribute a
    triggering packet if both its receiver time and its frame ID match.
    Hold-to-display also includes any later decoding and presentation.
    """
    if not (trace / "debug.csv").exists():
        return
    packets = read(trace / "pacing.csv")
    sent = {p["seq"]: p for p in packets}
    if len(sent) != len(packets):
        raise ValueError("ambiguous packet sequence")
    held, releases = {}, {}
    for r in read(trace / "debug.csv"):
        if r["event"] != "receive":
            continue
        info = dict(v.split("=", 1) for v in r["detail"].split() if "=" in v)
        packet = sent[r["seq"]]
        if int(info["held"]):
            held[packet["frame"]] = int(r["at_us"])
        if int(info["assembled"]):
            releases.setdefault((packet["frame"], r["at_us"]), []).append(packet)
    for f in read(trace / "frames.csv"):
        start = held.get(f["frame_id"])
        if start is None:
            continue
        stop = int(f["shown_us"]) if f["shown_us"] != "NA" else None
        if start < int(f["captured_us"]) or (stop is not None and stop < start):
            raise ValueError("non-causal reference wait")
        release = releases.get((f["trigger_frame"], f["shown_us"]), [])
        packet = release[0] if len(release) == 1 else {}
        yield dict(frame=f["frame_id"], held_us=start, shown_us=stop,
                   hold_to_show_us=None if stop is None else stop-start,
                   trigger_frame=f["trigger_frame"], trigger_packet=packet.get("seq"),
                   trigger_kind=packet.get("kind"))


def audit(metrics, traces, out):
    changes, frames, checks, held = [], [], [], []
    for result in read(metrics / "results.csv"):
        case, group = result["case"], result["group"]
        if Path(case).name != case or case in {"", ".", ".."}:
            raise ValueError("invalid case name")
        path = metrics / case / "frames.csv"
        events = read(path)
        with path.open(newline="", encoding="utf-8-sig") as f:
            rows, _, sessions = evaluate(csv.DictReader(f))
        if len(sessions) != 1 or len(rows)-1 != int(result["changes"]):
            raise ValueError(f"session or change count mismatch in {case}")
        changes.extend(dict(case=case, group=group, **r) for r in response_rows(events, rows[1:]))
        trace = traces / case
        if trace.is_dir():
            attempts = read(trace / "opportunities.csv")
            frames.extend(dict(case=case, **r) for r in trace_rows(trace, events, attempts))
            checks.extend(dict(case=case, **r) for r in pending_checks(attempts))
            held.extend(dict(case=case, **r) for r in held_rows(trace))
    out.mkdir(parents=True, exist_ok=False)
    save(out / "changes.csv", changes)
    save(out / "static_requests.csv", frames)
    save(out / "pending.csv", checks)
    save(out / "held.csv", held)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("metrics", type=Path)
    parser.add_argument("traces", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    audit(args.metrics, args.traces, args.output)
