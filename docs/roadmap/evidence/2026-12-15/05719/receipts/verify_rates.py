"""读取合成轨迹。交网、确认、解码、实显各按自己的时钟核对。"""

import csv
import sys
from collections import Counter
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "attempts"))
from cuts import sample
from results import control, frozen, load, lost, require, save, v1, value

T0 = 10_999_890
SEED5 = "d5a5868f1962c85b"
ARMS = {
    "control": "plain-ref5",
    "burst": "burst-5",
    "qp": "cause-qp",
    "fec": "cause-fec",
    "both": "cause-both",
    "joined": "joined-5",
    "priority": "priority-5",
    "independent": "independent-5",
    "inquiry": "inquiry-5",
    "exchange": "exchange-5",
    "receipt-only": "receipt-only-5",
}


TRIALS = (
    "plain-ref",
    "burst",
    "priority",
    "joined",
    "independent",
    "inquiry",
    "exchange",
    "receipt-only",
)


def read(path):
    with path.open(encoding="utf-8", newline="") as f:
        return list(csv.DictReader(f))


def values(line):
    return dict(word.split("=", 1) for word in line.split() if "=" in word)


def frame(folder, number):
    (row,) = (f for f in read(folder / "frames.csv") if int(f["frame_id"]) == number)
    return row


def encode(folder, number):
    (row,) = (
        values(line)
        for line in (folder / "encode.log").read_text().splitlines()
        if line.startswith(f"frame_id={number} ") and "outcome=encoded" in line
    )
    return row


def decisions(folder):
    with (folder / "network.csv").open() as f:
        for row in csv.DictReader(f):
            if row["function"] in {"rate.receipt", "rate.budget"}:
                yield row, values(row["detail"])


def rates(root):
    for label in ("evidence", "continuity"):
        folder = root / (label + "-shadow5")
        events = list(decisions(folder))
        for fb, number in [(241, 197), (487, 361)]:
            (sample,) = (
                v
                for r, v in events
                if r["function"] == "rate.receipt" and r["feedback_seq"] == str(fb)
            )
            ((r, v),) = (
                (r, v)
                for r, v in events
                if r["function"] == "rate.budget" and r["frame_id"] == str(number)
            )
            actual = encode(folder, number)
            yield dict(
                case=label,
                feedback=fb,
                frame=number,
                at_us=r["at_us"],
                sample_us=sample["at_us"],
                sample_bps=sample["delivered_bps"],
                target_bps=sample["target_bps"],
                qualified=sample["qualified"],
                **v,
                allowed=actual["allowed"],
                qp=actual["final_qp"],
            )


def switches(root):
    for label, name in ARMS.items():
        folder = root / name
        row = next(
            f for f in read(folder / "frames.csv") if int(f["captured_us"]) == T0
        )
        number = row["frame_id"]
        shown = int(row["shown_us"])
        e = encode(folder, number)
        wire = [p for p in read(folder / "pacing.csv") if p["frame"] == number]
        arrival = {
            p["seq"]: int(p["arrived_us"]) for p in read(folder / "arrivals.csv")
        }
        delivered = [
            p for p in wire if p["seq"] in arrival and arrival[p["seq"]] <= shown
        ]
        counts = Counter(p["kind"] for p in delivered)
        originals = sum(p["kind"] == "original" for p in wire)
        # 同一原片的多次发送只贡献一次。同帧 RS 每个不同校验编号各贡献一次。
        symbols = {(p["kind"] == "parity", p["fragment"]) for p in delivered}
        (last,) = (p for p in delivered if arrival[p["seq"]] == shown)
        require(len(symbols) == originals, f"{label} 实显时独立片不全")
        yield {
            "case": label,
            "frame": number,
            "qp": e["final_qp"],
            "payload": row["payload_bytes"],
            "originals": originals,
            "parity_bytes": row["parity_bytes"],
            "retry_bytes": row["retry_bytes"],
            "arrived_data": counts["original"],
            "arrived_parity": counts["parity"],
            "arrived_retry": counts["rtx"],
            "duplicates": len(delivered) - len(symbols),
            "last_seq": last["seq"],
            "last_kind": last["kind"],
            "shown_us": shown,
            "wait_us": shown - T0,
            "db": row["luma_psnr_db"],
        }


def gate(folder):
    base = {k: v for k, v in control.items() if v["name"] == "ms-05719"}
    for name in TRIALS:
        trial = load(folder / (name + ".csv"))
        require(trial.keys() == base.keys() and len(base) == 12, "缺世界")
        if name == "plain-ref":
            for k, row in trial.items():
                require(
                    all(
                        base[k][field] == v
                        for field, v in row.items()
                        if field != "wall_ms"
                    ),
                    "只读版本发生变化",
                )
        yield {
            "case": name,
            "changed": sum(
                r["fingerprint"] != base[k]["fingerprint"] for k, r in trial.items()
            ),
            "losses": len(lost(base, trial)),
            "wins": len(lost(trial, base)),
            "v1_losses": len(lost(v1, trial)),
            "frozen_losses": len(lost(frozen, trial)),
        }


def settlement(root):
    for label in ("independent", "inquiry", "exchange"):
        folder = root / ARMS[label]
        before, tail, after = [frame(folder, n) for n in (328, 329, 330)]
        events = read(folder / "feedback.csv")
        for number in (452, 453):
            (ack,) = (e for e in events if int(e["seq"]) == number)
            require(
                ack["processed_us"] == "NA" and ack["reason"] == "settled",
                "静默前的确认未丢",
            )
        questions = [
            r
            for r in read(folder / "network.csv")
            if r["function"] == "sender.question"
            and r["phase"] == "enter"
            and r["frame_id"] == "329"
        ]
        (reply,) = (r for r in events if r["seq"] == "454")
        if label == "exchange":
            require(
                reply["reason"] == "confirmation"
                and reply["recv_Bps"] == "0"
                and not reply["arrivals"],
                "答复不能创造带宽样本",
            )
            require(
                before["settled_us"] == tail["settled_us"] == reply["processed_us"],
                "前序帧未同步结算",
            )
        yield {
            "case": label,
            "questions_us": "|".join(r["at_us"] for r in questions),
            "reply": reply["reason"],
            "shown_328": before["shown_us"],
            "shown_329": tail["shown_us"],
            "result_328": before["verdict"],
            "settled_328": before["settled_us"],
            "settled_329": tail["settled_us"],
            "next_key": after["key"],
            "next_capture": after["captured_us"],
            "next_bytes": after["payload_bytes"],
        }


def arrival_clocks(folder):
    """同一批已确认原片，逐个关联出队、实际到达及报告时刻。不能按片号推断到达顺序。"""
    from collections import defaultdict

    schedules = {}
    groups = defaultdict(list)
    with (folder / "network.csv").open() as f:
        for r in csv.DictReader(f):
            seq = r["media_seq"]
            if r["function"] == "sim.schedule" and seq != "NA":
                data = values(r["detail"])
                schedules[seq] = int(data["depart_us"]), int(data["arrival_us"])
            elif (
                r["function"] == "history.resolve"
                and r["frame_id"] != "NA"
                and "recv_us=Some" in r["detail"]
            ):
                data = values(r["detail"])
                departure, arrival = schedules[seq]
                reported = int(data["recv_us"][5:-1])
                groups[r["frame_id"]].append(
                    (reported, departure, int(data["bytes"]), arrival)
                )
    return groups


def audit_changes(root):
    """逐包复算容量下降和越过真实线路速率的上调，不把已确认下界归入未证实。"""
    for key in ("plain-ref", "exchange"):
        folder = root / ARMS["control" if key == "plain-ref" else key]
        receives = arrival_clocks(folder)
        cuts = 0
        for r in read(folder / "measures.csv"):
            before, after = int(r["capacity_before_bps"]), int(r["capacity_after_bps"])
            if before == after or (
                before < after and (after <= 8000000 or r["probe"] == "true")
            ):
                continue
            hits = receives[r["id"]]
            duration, measured = sample(hits, 0)
            service, departed = sample(hits, 1)
            actual, delivered = sample(hits, 3)
            require(
                duration == int(r["recv_us"]) and len(hits) == int(r["arrived"]),
                "到达窗口未对齐",
            )
            if after < before:
                cuts += 1
                require(
                    r["verdict"] == "Capacity" and measured == int(r["sample_bps"]),
                    "降速样本不同",
                )
                kind = "cut"
            else:
                kind = "peak"
                admitted = min(measured, int(r["trial_limit_bytes_per_s"]) * 8)
                require(
                    r["verdict"] == "AtLeast"
                    and r["evidence"] in ("Unconfirmed", "LowerBound"),
                    "上调分类不符",
                )
                require(
                    admitted == int(r["sample_bps"])
                    and after == min(admitted, before * 3 // 2),
                    "上调预算不符",
                )
            yield {
                "case": key,
                "frame": r["id"],
                "at_us": r["at_us"],
                "direction": kind,
                "evidence": r["evidence"],
                "before": before,
                "after": after,
                "depart_us": service,
                "actual_us": actual,
                "actual_bps": delivered,
                "receive_us": duration,
                "depart_bps": departed,
                "receive_bps": measured,
            }
        require(
            cuts == int(load(root / (key + ".csv"))[SEED5]["rate_cuts"]),
            "实际降速次数不同",
        )


def check_changes(folder):
    records = read(folder / "rate_changes.csv")
    for case, expected in (
        ("plain-ref", (22, 21, 26, 20)),
        ("exchange", (36, 36, 42, 34)),
    ):
        rows = [r for r in records if r["case"] == case]
        cuts = [r for r in rows if r["direction"] == "cut"]
        peaks = [r for r in rows if r["direction"] == "peak"]
        actual = (
            len(cuts),
            sum(int(r["before"]) > 8_000_000 for r in cuts),
            len(peaks),
            sum(int(r["depart_bps"]) <= int(r["before"]) for r in peaks),
        )
        require(actual == expected, f"{case} 降速与上调窗口不符")
        require(
            all(
                int(r["depart_bps"]) <= 8_000_000 < int(r["actual_bps"]) for r in peaks
            ),
            "不能将回报超额归因于出队后压缩",
        )
    (lower,) = (
        r for r in records if r["direction"] == "peak" and r["evidence"] == "LowerBound"
    )
    require(lower["frame"] == "496" and lower["case"] == "exchange", "独立下界事件改变")


def compare(folder):
    check_changes(folder)
    test_round = read(folder / "settlement.csv")
    require(
        [r["questions_us"] for r in test_round]
        == ["", "20725000", "20725000|20800000"],
        "询问时钟改变",
    )
    require(
        [r["result_328"] for r in test_round] == ["timeout", "timeout", "ack"],
        "重复询问未能纠正结算",
    )

    rows = read(folder / "switch.csv")
    test = {v["case"]: v for v in rows}
    require(len(test) == len(ARMS) == len(rows), "缺对照")
    for arm in ("burst", "qp"):
        alt = "fec" if arm == "burst" else "both"
        for field in ("wait_us", "db", "payload", "last_seq", "last_kind"):
            require(test[arm][field] == test[alt][field], f"校验干预改变了 {field}")
    for field in ("payload", "qp", "originals", "db", "parity_bytes"):
        require(test["burst"][field] == test["joined"][field], f"仲裁不应改变 {field}")
    prices = read(folder / "budget.csv")
    require(
        [(r["frame"], r["change_bytes"]) for r in prices]
        == [
            ("197", "Some(58212)"),
            ("361", "Some(27660)"),
            ("197", "Some(58212)"),
            ("361", "Some(41712)"),
        ],
        "预算复验不符",
    )
    require(
        all(
            row["wait_us"] == test["independent"]["wait_us"]
            for row in (test["inquiry"], test["exchange"])
        ),
        "静默询问不应修改第 195 帧",
    )
    require(
        test["independent"]["payload"] == test["control"]["payload"],
        "只改顺序不应改变首个切窗的编码",
    )
    for row in gate(folder):
        print(row)
    priority = load(folder / "priority.csv")
    arms = [
        v1,
        priority,
        load(folder / "plain-ref-x.csv"),
        load(folder / "priority-x.csv"),
    ]
    for key, field in sorted(lost(v1, priority)):
        print(
            "priority",
            priority[key]["seed"],
            field,
            *[value(arm[key], field) for arm in arms],
        )


def extract(root, out):
    out.mkdir()
    save(out / "budget.csv", list(rates(root)))
    save(out / "rate_changes.csv", list(audit_changes(root)))
    save(out / "switch.csv", list(switches(root)))
    save(out / "settlement.csv", list(settlement(root)))
    for label, name in ARMS.items():
        if label in {"qp", "fec", "both"}:
            continue
        variant = "plain-ref" if label == "control" else label
        actual = (root / name / "phases.txt").read_text().split()[-1]
        require(
            load(root / (variant + ".csv"))[SEED5]["fingerprint"] == actual,
            "轨迹与批跑不符",
        )
    for name in TRIALS:
        (out / (name + ".csv")).write_bytes((root / (name + ".csv")).read_bytes())
    for key, old, new in (("plain-ref", 3583, 3581), ("priority", 3581, 3583)):
        log = (root / (key + "-x.log")).read_text()
        require(
            f"exchange,12499875,12499875,2,{old},{old},{new},0," in log,
            "抽签交换不符合预期",
        )
        name = key + "-x.csv"
        (out / name).write_bytes((root / name).read_bytes())
    for file in out.glob("*.csv"):
        original = HERE / file.name
        if not original.exists():
            continue
        expected = read(original)
        actual = read(file)
        for group in (expected, actual):
            for row in group:
                row.pop("wall_ms", None)
        require(expected == actual, f"{file.name} 复验不一致")
    compare(out)


if __name__ == "__main__":
    if len(sys.argv) == 1:
        compare(HERE)
    else:
        extract(*map(Path, sys.argv[1:]))
