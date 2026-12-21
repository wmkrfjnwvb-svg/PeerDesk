"""Independently check the evidence behind a passing native text run.

The source catalogue and display slots determine observation times. The OCR
transcript determines the error totals. The runner never trusts a precomputed
pass column to prove that a missing picture, interval or row was measured.
"""
import csv
from functools import lru_cache
import math
from pathlib import Path

SECOND = 1_000_000
PHASES = 16
HZ = 60
OFFSETS = (100_000, 250_000, 500_000, SECOND)
SPECIMENS = (
    (12, "light", "订单金额未末Order"),
    (12, "dark", "安全口令日目Il1O0"),
    (14, "light", "支付金额土士Total"),
    (14, "dark", "登录口令己已B8S52"),
    (16, "light", "项目总额口回Price"),
    (16, "dark", "操作口令由田Pin01"),
)
HAN = frozenset("?" + "".join(label[:6] for _, _, label in SPECIMENS))
COUNTS = "chars,edits,unknown,critical_digits,critical_errors"
QUALITY = "psnr_db,ssim,edge_mse"
ROW = f"font_px,background,top,expected,recognized,{COUNTS},{QUALITY}"
REFERENCE = f"scene,generated_us,revision,scroll_px,{ROW}"
TEXT = f"phase_us,at_us,expected_scene,actual_scene,basis,{ROW}"
DISPLAY = ("phase_us,at_us,held_us,elapsed_us,checkpoint,expected,actual,frame_id,status,"
           f"{COUNTS},{QUALITY},same_psnr_db,same_ssim")
SLOTS = ("phase_us,slot,at_us,submitted_us,frame_id,sei_source,scene,generated_us,"
         "fresh,replaced,action_id,mismatch,superseded_total")
SOURCES = ("epoch,scene,generated_us,source,inputs,receipt,action_id,seq,"
           "issued_us,injected_us,kind,revision,scroll_px")


def _check(ok, message):
    if not ok:
        raise ValueError(message)


def _rows(path, header):
    fields = header.split(",")
    with path.open(encoding="utf-8", newline="") as f:
        rows = csv.reader(f, strict=True)
        _check(next(rows, None) == fields, f"unexpected text schema in {path}")
        for row in rows:
            _check(len(row) == len(fields), f"malformed {path} row {rows.line_num}")
            yield row


def _table(path, header):
    keys = header.split(",")
    for row in _rows(path, header):
        yield dict(zip(keys, row))


def _clock(folder):
    config = dict(p.split("=", 1) for p in (folder / "run.txt").read_text(
        encoding="utf-8").split() if "=" in p)
    world = {}
    for line in (folder / "input.world").read_text(encoding="utf-8").splitlines():
        parts = line.split()
        if parts and (parts[0] in ("fps", "seed", "phases") or parts[0].startswith("phase.")):
            _check(parts[0] not in world, "duplicate world field")
            world[parts[0]] = parts[1:]
    seed = int(world["seed"][0])
    original = int(world["fps"][0])
    hz = int(config["fps"])
    _check(config["mode"] == "Text" and seed == int(config["seed"])
           and 0 < hz <= 60 and original > 0, "invalid text scene clock")
    # rtc-world applies a requested rate to each original phase separately.
    frames = 0
    for i in range(int(world["phases"][0])):
        fields = dict(kv.split("=", 1) for kv in world[f"phase.{i}"])
        count = int(fields["frames"])
        _check(count >= 0, "negative phase duration")
        frames += (count * hz + original - 1) // original
    _check(frames > 0, "empty text workload")
    return seed, frames * SECOND // hz + 2 * SECOND, _actions(frames, hz)


def _actions(frames, hz):
    # Same 8-second reading task and submit_input cadence as rtc::event_list.
    for cycle in range(0, frames, 8 * hz):
        for frame in range(cycle, min(cycle + hz, frames), 3):
            yield "typing", frame * SECOND // hz
        for frame in range(cycle + 2 * hz, min(cycle + 5 * hz, frames)):
            yield "scrolling", frame * SECOND // hz
        if cycle + 6 * hz < frames:
            yield "switching", (cycle + 6 * hz) * SECOND // hz


def _layout(seed, revision, scroll):
    # Match TextProbe::lines including the wrapping 64-bit amount generator.
    skip, offset = divmod(scroll, 24)
    for line in range(6):
        i = (skip + line) % 6
        size, theme, label = SPECIMENS[i]
        amount = (seed + revision * 104_729 + i * 1_000_003) % (1 << 64)
        yield (str(size), theme, str(71 - offset + line * 24),
               f"{label}{amount % 100_000_000:08d}")


@lru_cache(maxsize=8192)
def _errors(expected, read):
    if expected == read:
        return 0, 0, 0
    if not read:
        return len(expected), len(expected), 8
    _check(len(read) == len(expected)
           and all(ch in HAN for ch in read[:6])
           and all(ch == "?" or (ch.isascii() and ch.isalnum()) for ch in read[6:11])
           and all(ch in "0123456789OlISB?" for ch in read[11:]),
           "invalid OCR cell count or alphabet")
    # Unicode scalar Levenshtein, with critical digits compared by position.
    prev = list(range(len(read) + 1))
    for i, a in enumerate(expected, 1):
        cur = [i]
        for j, b in enumerate(read, 1):
            cur.append(min(prev[j - 1] + (a != b), prev[j] + 1, cur[-1] + 1))
        prev = cur
    return prev[-1], read.count("?"), sum(a != b for a, b in zip(expected[-8:], read[-8:]))


@lru_cache(maxsize=16384)
def _line(values, missing):
    # One fixed row has 6 CJK characters, 5 Latin cells and 8 critical digits.
    expected, recognized = values[3:5]
    _check(bool(recognized) != missing, "missing pixels and recognition disagree")
    edits, unknown, wrong = _errors(expected, recognized)
    _check(values[5:10] == ("19", str(edits), str(unknown), "8", str(wrong)),
           "OCR totals disagree with the recognized characters")
    if missing:
        _check(values[10:] == ("NA", "NA", "NA"), "pixel score without a picture")
        return edits, unknown, wrong, None
    db, similarity, edge = map(float, values[10:])
    _check(0 <= db <= 99 and -1 <= similarity <= 1 and 0 <= edge <= 65_025,
           "invalid text pixel metrics")
    return edits, unknown, wrong, (db, similarity, edge)


def _sources(folder, seed, end, actions):
    refs = _rows(folder / "text-reference.csv", REFERENCE)
    catalogue, changes = {}, {}
    previous = -1
    revision = scroll = 0
    for number, item in enumerate(_table(folder / "sources.csv", SOURCES), 1):
        scene = str(number)
        at = int(item["generated_us"])
        _check(item["scene"] == scene and previous <= at <= end, "invalid source timeline")
        if number == 1:
            _check(at == 0 and not item["kind"], "invalid initial source")
        else:
            issued = int(item["issued_us"])
            _check(next(actions, None) == (item["kind"], issued)
                   and item["action_id"] == str(number - 1)
                   and item["receipt"] == scene
                   and issued <= at == int(item["injected_us"]), "missing or misdated text action")
            if item["kind"] == "scrolling":
                scroll = (scroll + 4) % (1 << 32)
            else:
                revision += 1
        _check(item["revision"] == str(revision) and item["scroll_px"] == str(scroll),
               "source and text revision disagree")
        prefix = [scene, str(at), str(revision), str(scroll)]
        layout = tuple(_layout(seed, revision, scroll))
        for expected in layout:
            row = next(refs, None)
            _check(row and row[:4] == prefix and tuple(row[4:8]) == expected,
                   "missing or incorrect uncompressed specimen")
            *_, quality = _line(tuple(row[4:]), False)
            db, similarity, edge = quality
            _check(db == 99 and math.isclose(similarity, 1.0, abs_tol=1e-10) and edge == 0,
                   "reference must use uncompressed pixels")
        catalogue[scene] = (at, item["source"], layout)
        # All injections due at one instant run before observe(). Only the
        # last such source is expected, but every reference is retained above.
        changes[at] = scene
        previous = at
    _check(catalogue and next(refs, None) is None and next(actions, None) is None,
           "incomplete or extra text references")
    return catalogue, changes


def _slots(path, phase, catalogue, end):
    def due(slot):
        return ((slot * PHASES + phase) * SECOND + HZ * PHASES - 1) // (HZ * PHASES)

    updates = {}
    previous = ("", "", "", "")
    latest_action = superseded = 0
    count = 0
    for slot, row in enumerate(_table(path, SLOTS)):
        t = due(slot)
        _check(t <= end and row["at_us"] == str(t) and row["slot"] == str(slot)
               and row["phase_us"] == str(due(0)), "noncontiguous virtual scanout")
        scene, frame = row["scene"], row["frame_id"]
        visible = (scene, frame, row["submitted_us"], row["sei_source"])
        _check(row["mismatch"] == "0", "disagreement between SEI and visual receipt")
        skipped = int(row["superseded_total"])
        _check(skipped >= superseded, "replacement counter regressed")
        if row["replaced"] == "1":
            _check(scene in catalogue and frame and 0 <= int(frame) < 2**32,
                   "replacement without identifiable pixels")
            created, submitted, _ = catalogue[scene]
            _check(submitted and created <= int(row["submitted_us"]) <= t
                   and row["sei_source"] in ("", submitted), "invalid picture attribution")
            _check(int(scene) >= int(previous[0] or 0), "display regressed")
            updates[t] = scene, frame
        else:
            _check(row["replaced"] == "0" and visible == previous and skipped == superseded,
                   "held picture changed")
        superseded = skipped
        # Every post-background text source is caused by one input. Unlike
        # general animation there is no independent producer in this mode.
        action = ""
        if scene != previous[0] and scene != "1":
            latest_action += 1
            _check(int(scene) == latest_action + 1, "skipped text input outcome")
            action = str(latest_action)
        _check(row["action_id"] == action, "incorrect visible input receipt")
        _check(row["fresh"] == str(int(scene != previous[0]))
               and row["generated_us"] == (str(catalogue[scene][0]) if scene else ""),
               "invalid new-source or generation evidence")
        previous = visible
        count += 1
    _check(updates and due(count) > end and latest_action == len(catalogue) - 1,
           "incomplete display clock or missing text input")
    return updates, str(due(0))


def _ocr(rows, prefix, layout, missing):
    raw = []
    edits = unknown = wrong = 0
    errors, similarities, edges = [], [], []
    for expected in layout:
        row = next(rows, None)
        _check(row and row[:5] == prefix and tuple(row[5:9]) == expected,
               "missing, duplicate or misattributed OCR row")
        values = tuple(row[5:])
        raw.append(values)
        e, u, w, quality = _line(values, missing)
        edits += e
        unknown += u
        wrong += w
        if quality:
            db, similarity, edge = quality
            errors.append(0.0 if db == 99 else 10 ** (-db / 10))
            similarities.append(similarity)
            edges.append(edge)
    return (114, edits, unknown, 48, wrong), (errors, similarities, edges), raw


def _pixels(row, quality, same=False):
    errors, similarities, edges = quality
    names = ("same_psnr_db", "same_ssim") if same else ("psnr_db", "ssim", "edge_mse")
    if not errors:
        _check(all(row[k] == "NA" for k in names), "missing image has a pixel score")
        return
    # Six equally sized rows. PSNR pools squared pixel errors before taking
    # logs. SSIM pools the same count of Gaussian windows in every row.
    psnr = -10 * math.log10(sum(errors) / 6) if any(errors) else 99.0
    for name, expected in zip(names, (psnr, sum(similarities) / 6)):
        _check(math.isclose(float(row[name]), expected, rel_tol=1e-9, abs_tol=1e-9),
               f"inconsistent pooled {name}")
    if not same:
        # The individual edge pixel counts are not in the report. A pooled
        # error must lie in the convex hull regardless of those counts.
        _check(min(edges) - 1e-8 <= float(row["edge_mse"]) <= max(edges) + 1e-8,
               "inconsistent pooled edge error")


def _phase(folder, phase, catalogue, changes, end):
    updates, phase_us = _slots(folder / "slots.csv", phase, catalogue, end)
    checks = set()
    starts = list(changes)
    for start, stop in zip(starts, starts[1:] + [end + 1]):
        # A later scene cancels the previous revision's pending checkpoints,
        # including one that coincides exactly with the change.
        checks.update(start + d for d in OFFSETS if start + d < stop)
    times = sorted(set(changes) | set(updates) | checks)
    readings = _table(folder / "display.csv", DISPLAY)
    rows = _rows(folder / "text.csv", TEXT)
    totals = {500_000: [0, 0], SECOND: [0, 0]}
    chars_us = edits_us = 0
    expected = actual = frame = ""
    previous_same = None
    for at, stop in zip(times, times[1:] + [end]):
        expected = changes.get(at, expected)
        actual, frame = updates.get(at, (actual, frame))
        elapsed = at - catalogue[expected][0]
        held = stop - at
        status = "missing" if not actual else "current" if actual == expected else "stale"
        row = next(readings, None)
        _check(row and (row["phase_us"], row["at_us"], row["held_us"], row["elapsed_us"],
                        row["checkpoint"], row["expected"], row["actual"],
                        row["frame_id"], row["status"]) ==
               (phase_us, str(at), str(held), str(elapsed), str(int(at in checks)),
                expected, actual, frame, status), f"incorrect text observation at {at} us")

        prefix = [phase_us, str(at), expected, actual]
        counts, scores, target = _ocr(rows, prefix + ["target"], catalogue[expected][2], not actual)
        _check([row[k] for k in COUNTS.split(",")] == list(map(str, counts)),
               "character or critical digit totals do not match OCR")
        _pixels(row, scores)
        if actual:
            _, same, transcript = _ocr(rows, prefix + ["same"], catalogue[actual][2], False)
            _check(expected != actual or target == transcript, "same picture has two scores")
            _check(at in updates or transcript == previous_same, "held image changed its OCR")
            previous_same = transcript
            _pixels(row, same, same=True)
        else:
            _pixels(row, ([], [], []), same=True)
        chars, edits, _, _, wrong = counts
        if at in checks and elapsed in totals:
            totals[elapsed][0] += chars
            totals[elapsed][1] += edits
        if elapsed >= 500_000:
            _check(status == "current" and wrong == 0, "stale, missing or incorrect stable text")
            chars_us += chars * held
            edits_us += edits * held
    _check(next(readings, None) is None and next(rows, None) is None,
           "extra observations or OCR rows")
    for offset, (chars, edits) in totals.items():
        _check(chars and edits * 100 <= chars, f"incomplete or failed {offset} us CER")
    _check(edits_us * 100 <= chars_us, "stable time-weighted CER exceeds 1%")


def validate_text(folder, phases):
    """Raise ValueError for a passing text run with incomplete or inconsistent evidence."""
    folder = Path(folder)
    seed, end, actions = _clock(folder)
    catalogue, changes = _sources(folder, seed, end, actions)
    phases = list(phases)
    _check(phases == [f"phase-{i:02}" for i in range(PHASES)], "incomplete text phase roster")
    for index, name in enumerate(phases):
        try:
            _phase(folder / name, index, catalogue, changes, end)
        except ValueError as exc:
            raise ValueError(f"{name}: {exc}") from exc
