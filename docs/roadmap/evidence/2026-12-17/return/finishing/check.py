"""验证静止画面和恢复输入两份独立对照，不需要重新运行编码。"""
import csv
import gzip
from pathlib import Path

ROOT = Path(__file__).resolve().parent


def table(variant, name):
    if name:
        f = gzip.open(ROOT / f"{variant}-{name}.csv.gz", "rt", encoding="utf-8")
    else:
        f = (ROOT / f"{variant}.csv").open(encoding="utf-8")
    with f:
        return list(csv.DictReader(f))


def pair(prefix, name):
    return [table(prefix + key, name) for key in ("baseline", "dispatched")]


def probes(prefix):
    times = []
    results = []
    for name in ("baseline", "dispatched"):
        rows = table(prefix + name, "pacing")
        sent = [x for x in rows if x["group"] == "2147483649"]
        times.append([(x["at_us"], x["wire_bytes"], x["rate_bps"]) for x in sent])
        arrived = {x["seq"]: x["arrived_us"] for x in table(prefix + name, "arrivals")}
        assert len(sent) == 8
        assert all(x["wire_bytes"] == "1200" for x in sent)
        actual = [int(arrived[x["seq"]]) for x in sent]
        result, = [x for x in table(prefix + name, "measures")
                   if x["probe"] == "true" and x["id"] == "2147483649"]
        assert result["send_us"] == "2359"
        results.append((result["recv_us"], result["verdict"], result["rate_after_bps"]))
        print(prefix + name, sent[0]["seq"], actual, results[-1])
    assert times[0] == times[1]
    assert results == [("5500", "Probed", "8552723"), ("7250", "Unused(Band)", "7114648")]


def tail():
    base, trial = pair("", "frames")
    assert len(base) == len(trial) == 27
    for old, new in zip(base, trial, strict=True):
        changes = {k for k, v in old.items() if new[k] != v}
        assert changes == ({"last_send_us", "retry_bytes"} if old["frame_id"] == "27" else set())
    assert base[-1]["retry_bytes"] == "3804" and trial[-1]["retry_bytes"] == "0"
    assert pair("", "freshness")[0] == pair("", "freshness")[1]
    shown = {r["frame_id"]: int(r["shown_us"]) for r in base}
    original = table("baseline", "pacing")
    copies = [x for x in original if x["kind"] == "rtx"]
    assert len(copies) == 172 and all(int(x["at_us"]) > shown[x["frame"]] for x in copies)
    before, after = [{x["seq"]: x for x in rows} for rows in pair("", "feedback")]
    assert all(before[str(i)] == after[str(i)] for i in range(81))
    assert before["81"]["scheduled"] == "27:24|27:25|27:26|27:27"
    assert not after["81"]["scheduled"]
    assert before["81"]["progress"] == "27:24"
    assert int(before["82"]["processed_us"]) - int(before["81"]["processed_us"]) == 22179
    assert before["82"]["floor"] == after["82"]["floor"] == "27"
    by_seq = {x["seq"]: x for x in original if x["frame"] == "27"}
    assert all(int(x["at_us"]) < 4930132 for x in by_seq.values() if x["kind"] == "parity")
    assert sum(x["kind"] == "parity" for x in by_seq.values()) == 5
    ages = []
    for key in ("80", "81"):
        for entry in before[key]["arrivals"].split("|"):
            seq, arrival = entry.split(":")
            assert arrival.isdigit() and by_seq[seq]["kind"] == "original"
            ages.append(int(before[key]["processed_us"]) - int(by_seq[seq]["at_us"]))
    assert seq == "978" and len(ages) == 24
    assert 2 * max(ages) - min(ages) == 224292
    print("第 27 帧的原片回报包龄上界 224292 µs，下一份确认相隔 22179 µs")


def check(prefix, fingerprint):
    a, b = [t[0] for t in pair(prefix, "")]
    assert a["world_hash"] == b["world_hash"] == fingerprint
    probes(prefix)
    print(fingerprint, a["sent_bytes"], b["sent_bytes"])
    if not prefix:
        assert (a["retransmitted"], b["retransmitted"]) == ("172", "168")
        assert int(a["sent_bytes"]) - int(b["sent_bytes"]) == 3804
        return
    assert (a["rate_p50_kbps"], b["rate_p50_kbps"]) == ("7062", "6968")
    assert (a["rate_time_p50_kbps"], b["rate_time_p50_kbps"]) == ("7062", "6986")
    old, new = [t[27] for t in pair(prefix, "frames")]
    assert old["captured_us"] == new["captured_us"]
    assert (old["qp"], new["qp"]) == ("17", "19")
    assert float(old["luma_psnr_db"]) > float(new["luma_psnr_db"])
    print("恢复后首幅亮度 dB", old["luma_psnr_db"], new["luma_psnr_db"])


if __name__ == "__main__":
    tail()
    check("", "e7fdfdd1dd60cbcd")
    check("resume-", "19bf9756a1d5f68e")
