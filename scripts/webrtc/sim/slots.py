"""Reconcile every simulated scanout with native decode callbacks, not just slot zero."""

import csv
import re

from inventory import check, fields, read
from text_evidence import HZ, PHASES, SECOND, SLOTS, SOURCES


def _end(folder, task):
    world = fields(folder / "input.world")
    original, fps = int(world["fps"]), task["fps"]
    check(0 < fps <= 60 and original == task["source_fps"], "invalid slot source rate")
    frames = 0
    for i in range(int(world["phases"])):
        spec = dict(p.split("=", 1) for p in world[f"phase.{i}"].split())
        n = int(spec["frames"])
        check(n >= 0, "negative phase length")
        # rtc-world rescales each phase before event_list builds the timeline.
        frames += (n * fps + original - 1) // original
    check(frames, "empty slot workload")
    return frames * SECOND // fps + 2 * SECOND


def _catalogue(folder, end):
    scenes, sources = {}, {}
    previous = receipt = 0
    action = ""
    for i, row in enumerate(read(folder / "sources.csv"), 1):
        created = int(row["generated_us"])
        check(list(row) == SOURCES.split(",") and None not in row.values()
              and row["epoch"] == "1" and row["scene"] == str(i)
              and previous <= created <= end and (i > 1 or created == 0), "invalid source timeline")
        previous = created
        if row["action_id"]:
            receipt, action = i, row["action_id"]
            check(int(action) > 0 and 0 <= int(row["issued_us"]) <= int(row["injected_us"]) <= created,
                  "invalid input behind visible picture")
        check(row["receipt"] == str(receipt), "invalid visual receipt")
        source = row["source"]
        if source:
            check(0 < int(source) < 2**64 and source not in sources, "invalid submitted source")
            sources[source] = created
            scenes[str(i)] = (created, source, receipt, action)
    check(scenes, "no submitted source")
    return scenes, sources


def _decoded(folder, end, sources):
    accepted = set()
    for row in read(folder / "accepted.tsv", "\t"):
        source, frame = row["source"], row["frame"]
        check(source in sources and sources[source] <= int(row["observed_us"]) <= end
              and 0 < int(frame) < 2**32, "invalid accepted frame")
        accepted.add((frame, source))
    check(accepted, "no accepted frames")
    base = None
    pictures = []
    for row in read(folder / "rtc.tsv", "\t"):
        if row["event"] == "trace_start":
            check(base is None, "duplicate trace start")
            base = int(row["world_us"])
        elif row["event"] == "decoded":
            match = re.match(r"frame=([0-9]+) source=(?:None|Some\(([0-9]+)\)) ", row["value"])
            check(base is not None and row["host"] == "false" and match, "invalid decoder event")
            at = int(row["world_us"]) - base
            frame, source = match.groups("")
            check(0 <= at <= end and (not pictures or at >= pictures[-1][0]),
                  "decode outside display timeline")
            # A device without input timestamps has pixels but no matched SEI.
            # accepted.tsv records the loop's observation time, not encode time.
            check((frame == "0" and not source) or
                  ((frame, source) in accepted and sources[source] <= at),
                  "decoded frame has no matching accepted picture")
            pictures.append((at, frame, source))
    check(pictures, "no decoded pictures")
    return pictures


def _validate_phase(path, phase, end, replay, scenes, pictures, identified):
    def due(slot):
        return ((slot * PHASES + phase) * SECOND + HZ * PHASES - 1) // (HZ * PHASES)

    first = str(due(0))
    consumed = superseded = latest = last_receipt = count = 0
    visible = [""] * 5
    with path.open(encoding="utf-8", newline="") as f:
        rows = csv.reader(f, strict=True)
        check(next(rows, None) == SLOTS.split(","), "invalid scanout schema")
        for slot, row in enumerate(rows):
            t = due(slot)
            check(len(row) == 13 and t <= end and row[:3] == [first, str(slot), str(t)],
                  "noncontiguous display clock")
            submitted, frame, sei, scene, generated, fresh, replaced, action, mismatch, skipped = row[3:]
            check(mismatch == "0" and replaced in ("0", "1"), "invalid scanout flags")
            expected_action, is_new = "", False
            if replaced == "1":
                # Display::present overwrites earlier callbacks between two
                # ticks. Only the final picture in this batch reaches scanout.
                delta = int(skipped) - superseded
                consumed += delta + 1
                check(delta >= 0 and consumed <= len(pictures), "invalid overwrite counter")
                superseded += delta
                at, fid, source = pictures[consumed - 1]
                check(at <= t and (submitted, frame, sei) == (str(at), fid, source),
                      "scanout does not match the latest pending decoder callback")
                check(identified.setdefault(consumed, scene) == scene,
                      "same decoded picture identified differently across phases")
                if scene:
                    check(scene in scenes, "picture has no submitted scene")
                    created, sample, receipt, applied = scenes[scene]
                    check(generated == str(created) and created <= at
                          and (sei == sample or (not replay and not sei)), "bad source attribution")
                    check(replay or int(scene) >= latest, "marked scene regressed")
                    is_new = int(scene) > latest
                    latest = max(latest, int(scene))
                    if not replay and receipt > last_receipt:
                        last_receipt, expected_action = receipt, applied
                else:
                    # The simulation's software decoder always returns pixels.
                    # Only Original mode without SEI lacks a scene identity.
                    check(replay and not sei and not generated, "missing scene attribution")
                visible = row[3:8]
            else:
                check(row[3:8] == visible and skipped == str(superseded), "held picture changed")
            check(fresh == str(int(is_new)) and action == expected_action,
                  "invalid fresh source or input receipt")
            # A callback generated after the current advance can bear exactly
            # this tick's timestamp. Earlier callbacks must already be drained.
            check(consumed == len(pictures) or pictures[consumed][0] >= t,
                  "older decode omitted at scanout")
            count += 1
    check(latest and due(count) > end, "incomplete display clock or no visible source")


def validate_slots(folder, phases, task):
    """Validate a passing run across all virtual displays, including the drain."""
    phases = list(phases)
    check(phases == [f"phase-{i:02}" for i in range(PHASES)], "incomplete slot phase roster")
    end = _end(folder, task)
    scenes, sources = _catalogue(folder, end)
    pictures = _decoded(folder, end, sources)
    identified = {}
    for phase, name in enumerate(phases):
        try:
            _validate_phase(folder / name / "slots.csv", phase, end, task["mode"] == "replay",
                            scenes, pictures, identified)
        except ValueError as error:
            raise ValueError(f"{name}/slots.csv: {error}") from error
