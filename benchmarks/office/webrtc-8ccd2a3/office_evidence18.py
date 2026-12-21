"""Verify pixel receipts and last-page legibility for two isolated changes and a timing ablation."""
import json
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent
sys.path.insert(0, str(ROOT))
import action_chain as a
from office_motion import scrolling
from four_way import check, read, parse

ARMS = [["K12","rephase12-24","2e57d831de1d5be573b19316add1397a6d40726e"],
        ["Q15","delta15-24","0b6d3c1ce1f240cc3e4dc6fb2ea1c7f881ecab5d"],
        ["R16","sparse16-24","dafb103f6ee8ce8f292b790f9d6d973149d2f4c1"],
        ["G17","grant17-24","d3cfdc64867aebf6bf77d422f681f4d4ce5dd4c3"],
        ["E18","elapsed18-24","aa7349c705b7d2e396429d50dcd4f228ccd57fdf"]]


def sdk_sha(version):
    return ("552a5019625986f4bf40f44af47d9d8ec80b18bdbac77122cd719ab35553fb9f" if version == "G17"
            else "f8e160e9a80e8c700d8348ba7867f2e5ddeac1efb8da1aff4b87062942bd8326")

def verify_ocr(path, scene, ledger):
    """Recompute the six target lines of each final-page observation."""
    ref = {r["top"]: r["expected"] for r in read(path.parent/"text-reference.csv", ",")
           if int(r["scene"]) == scene}
    check(len(ref) == 6 and all(len(s) == 19 and s[-8:].isdigit() for s in ref.values()), "layout")
    lines = (r for r in read(path/"text.csv", ",")
             if r["basis"] == "target" and int(r["expected_scene"]) == scene)
    for row in ledger:
        used, wrong, edits = set(), 0, 0
        for _ in range(6):
            line = next(lines)
            top = line["top"]
            check(top not in used and ref[top] == line["expected"] and
                  line["at_us"] == row["at_us"] and line["actual_scene"] == row["actual"] and
                  line["phase_us"] == row["phase_us"], "OCR source")
            used.add(top)
            text = line["recognized"]
            check(len(text) in (0, 19), "truncated OCR")
            errs = sum(x != y for x, y in zip(ref[top][-8:], text[-8:])) if text else 8
            check(errs == int(line["critical_errors"]), "digit count")
            wrong += errs
            edits += int(line["edits"])
        check(wrong == int(row["critical_errors"]) and int(row["chars"]) == 114 and
              edits == int(row["edits"]), "inconsistent target scoring")
    check(next(lines, None) is None, "extra OCR rows")


def chosen(row, version):
    path = (row["family"], row["route"], row["mode"])
    return path in {("4G", "direct", "text"), ("Microsoft", "relay", "text")} or (
        version in ("K12", "G17") and path == ("4G", "direct", "marker"))


def last_page(folder, ids, data, deadline, *, terminal_slot=False):
    src, _, _, _, accepted, decoded, _ = data
    scene = max(src)
    page = src[scene]
    issued, generated = int(page["issued_us"]), int(page["generated_us"])
    action = int(page["action_id"])
    check(int(page["receipt"]) == scene and generated >= issued, "last text action")
    for phase in range(16):
        path = folder / f"phase-{phase:02}"
        picked, visible, last_slot, _ = a.scanout(path, phase, src, accepted, decoded)
        ledger = [r for r in read(path/"display.csv", ",") if int(r["expected"]) == scene]
        verify_ocr(path, scene, ledger)
        final_id = max(int(parse(line)["id"]) for line in (path/"timing.txt").read_text().splitlines()
                       if line.startswith("action "))
        check(action == final_id, "last input is not the final page")
        updates = iter(picked.values())
        following = next(updates, None)
        held_frame = None
        full_edits = None
        at = generated
        first = visible.get(action)
        shown = int(picked[first]["at_us"]) if first is not None else None
        readable, relapse, errors = None, False, None
        known = False
        one_second = []
        for index, r in enumerate(ledger):
            held = int(r["held_us"])
            # A replacement exactly at end of trace has no exposure interval.
            # Verify its frame and already-audited OCR. It cannot earn readability.
            if terminal_slot and held == 0:
                check(index == len(ledger)-1 and at == last_slot == int(r["at_us"])
                      and at-generated == int(r["elapsed_us"]) and r["checkpoint"] == "0"
                      and int(r["phase_us"]) == a.frame_clock(0, phase)
                      and int(r["critical_digits"]) == 48 and following is not None
                      and following["frame_id"] == r["frame_id"]
                      and int(following["at_us"]) == at and not following["action_id"]
                      and next(updates, None) is None, "invalid terminal display slot")
                continue
            check(int(r["phase_us"]) == a.frame_clock(0, phase) and int(r["at_us"]) == at
                  and at-generated == int(r["elapsed_us"]) and held > 0
                  and int(r["critical_digits"]) == 48, "text timeline")
            if r["checkpoint"] == "1" and at-generated == 1_000_000:
                one_second.append(int(r["critical_errors"]))
            while following is not None and int(following["at_us"]) <= at:
                held_frame = following["frame_id"]
                following = next(updates, None)
            check(r["frame_id"] == (held_frame or ""), "not the displayed frame")
            current = r["status"] == "current" and r["actual"] == str(scene)
            if current:
                frame = int(r["frame_id"])
                check(shown is not None and shown <= at and picked[frame]["scene"] == str(scene)
                      and int(picked[frame]["at_us"]) <= at, "unconfirmed text receipt")
                if not known:
                    check(at == shown and frame == first, "first confirmed display")
                    known, errors = True, int(r["critical_errors"])
            if current and int(r["critical_errors"]) == 0:
                if readable is None:
                    check(int(picked[frame]["at_us"]) == at, "held picture counted twice")
                    full_edits = int(r["edits"])
                    readable = at
            elif readable is not None:
                relapse = True
            at += held
        check(known == (shown is not None) and len(one_second) == 1, "incomplete text observation")
        yield dict(**ids, phase=phase, scene=scene, action=action, frame=first,
                   deadline_us=deadline, observed_until_us=at, issued_us=issued,
                   generated_us=generated, visible_us=shown, first_digits_ok_us=readable,
                   input_visible_us=None if shown is None else shown-issued,
                   input_digits_ok_us=None if readable is None else readable-issued,
                   visible_followup_us=None if shown is None else at-shown,
                   edits_at_first_digits_ok=full_edits, first_errors=errors, one_second_errors=one_second[0],
                   lost_after_digits_ok=relapse if readable is not None else None)


def traffic(folder, ids):
    # Half-open host trace window. PT 97 may contain both retransmission and
    # redundant payload. It cannot identify a nonempty GeneratePadding call.
    t0, = (int(r["world_us"]) for r in read(folder/"rtc.tsv") if r["event"] == "trace_start")
    total = dict(primary=0, rtx_payload=0, protection=0, pad=0, probe_payload_and_pad=0)
    opened = set()
    for row in read(folder/"wire.tsv"):
        if row["value"].startswith("sim_wire=open "):
            opened.add(row["host"])
        if row["host"] != "true":
            continue
        x = parse(row["value"])
        if x.get("sim_wire") != "tx" or not 3_700_000 <= int(row["world_us"])-t0 < 4_200_000:
            continue
        check(int(x["observed_us"]) == int(row["world_us"]), "wire time")
        if int(x["probe"]) != -1:
            total["probe_payload_and_pad"] += int(x["payload"]) + int(x["pad"])
        else:
            total["pad"] += int(x["pad"])
            field = {"96": "primary", "97": "rtx_payload", "35": "protection"}[x["pt"]]
            total[field] += int(x["payload"])
    check(opened == {"true", "false"}, "missing wire recorder")
    return dict(**ids, **total)


def main(out, repeats, arms):
    roster, parent = a.q.roster_and_seal()
    signatures = {}
    summaries, pages, traffic_rows = [], [], []
    full = [("primary", v, ROOT, folder, revision) for v, folder, revision in arms]
    actions, totals = a.audit(full)
    out.mkdir(exist_ok=False)
    (out/"primary.tsv").write_text(a.table(totals))
    (out/"scroll.tsv").write_text(a.table(list(scrolling(actions))))
    for _, version, _, name, revision in full:
        baseline = json.loads((ROOT/name/"manifest.json").read_text())
        jobs = [r for r in roster if chosen(r, version)]
        for trial, root in [("primary", ROOT), ("repeat", repeats)]:
            if root is None:
                continue
            meta = json.loads((root/name/"manifest.json").read_text())
            check(meta["binary"] == baseline["binary"] and meta["revision"] == revision,
                  "changed binary")
            compare = jobs if trial == "repeat" else roster
            check(sorted(meta["keys"]) == sorted(r["key"] for r in compare), "changed sample")
            if trial == "repeat":
                check(meta["simulation_sdk_sha256"] == sdk_sha(version), "SDK mismatch")
                check(a.q.sha(root/name/"manifest.json") != a.q.sha(ROOT/name/"manifest.json"),
                      "reused primary manifest")
            for r in compare:
                if r["mode"] == "replay":
                    continue
                ids = {k: r[k] for k in ("key", "family", "route", "mode")}
                ids.update(version=version, trial=trial)
                key = r["key"]
                folder = a.q.validated(version, key, parent, root)
                files = json.loads((folder/"receipt.json").read_text())["files"]
                check(set(files) == {str(f.relative_to(folder)) for f in folder.rglob("*")
                                     if f.is_file() and f.name != "receipt.json"}, "unsealed files")
                m, pixel, schedule, bins, route = a.q.measurements(folder)
                deadline = m["deadline_us"]
                sig = (schedule, bins, route, deadline)
                check(route == r["route"] and signatures.setdefault(key, sig) == sig, "changed trace")
                data = a.evidence(folder)
                hits = [ids | x for phase in range(16) for x in a.actions(folder, phase, data, deadline)]
                seen = {(x["phase"], x["action_id"], x["issued_us"]): x["latency_us"]
                        for x in hits if x["visible_us"] is not None}
                check(seen == pixel and len(hits) == int(m["issued"]), "action accounting")
                if r["mode"] == "text":
                    check("text-reference.csv" in files, "missing reference")
                    pages.extend(last_page(folder, ids, data, deadline))
                if r["family"] == "4G" and route == "direct":
                    traffic_rows.append(traffic(folder, ids))
                scroll, = scrolling(hits)
                block = [x for x in hits if 4_000_000 <= x["issued_us"] < 5_000_000]
                fields = ("issued", "timely", "visible", "visible_p95_us", "deadline_us",
                          "steady_fps", "gap_p99_us", "transport_bps", "verdict",
                          "critical_errors_1000000", "critical_digits_1000000")
                summaries.append(dict(**ids, **{k: m.get(k) for k in fields},
                                      block_issued=len(block),
                                      block_timely=sum(x["status"] == "timely" for x in block),
                                      scroll_issued=scroll["issued"], scroll_timely=scroll["timely"],
                                      receipt=a.q.sha(folder/"receipt.json")))
        print("validated", version, flush=True)
    for name, rows in [("last-page", pages), ("traffic", traffic_rows), ("actions", summaries)]:
        (out/f"{name}.tsv").write_text(a.table(rows))


if __name__ == "__main__":
    main(Path(sys.argv[1]), Path(sys.argv[2]), ARMS)
