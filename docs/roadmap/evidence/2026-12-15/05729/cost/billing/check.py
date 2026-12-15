"""复核隔离的四个世界。横带与历史冻结分别计分。"""
import csv
import gzip
import hashlib
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
from progress import compare, load
from audit_admission import read, require

SEED_3 = "b27c975a770c74fa"
SEED_10 = "f3f389e3932af873"


def table(name):
    with (HERE / name).open(encoding="utf-8", newline="") as source:
        return list(csv.DictReader(source))


def check_versions():
    for row in table("runs.csv"):
        patch = HERE / (row["run"] + ".patch.gz")
        if row["run"] == "transit":
            patch = patch.parent.parent / patch.name
        content = gzip.decompress(patch.read_bytes())
        require(hashlib.sha256(content).hexdigest() == row["patch_sha256"], "试验补丁不符")
    before = load(HERE / "transit.csv")
    after = load(HERE / "bill.csv")
    require(before.keys() == after.keys() and len(before) == 4, "世界不一致")
    require({r["seed"] for r in after.values()} == {"3", "9", "10", "12"}, "种子不一致")
    first = compare(before)
    last = compare(after)
    require(first.losses == {(SEED_3, "frames")}, "前次失败未复现")
    require(len(last.gains) == 20 and not last.losses, "四场相对横带计分变化")
    require(len(last.before) == 30 and not last.added and last.removed == {
        (SEED_3, "net_queue_dropped"), (SEED_10, "rate_cuts"), (SEED_10, "rate_deep_cuts")
    }, "历史退步变化")
    for key in before.keys() - {SEED_3}:
        require(all(v == after[key][k] for k, v in before[key].items() if k != "wall_ms"),
                "其他种子的轨迹变化")
    print("四场对横带 20 进 0 退。对冻结 30 → 27，消除 3 项，新增 0 项。")


def check_charge():
    previous, current = (table(n + "-end.csv") for n in ("transit", "bill"))
    require(previous[:-1] == current[:len(previous) - 1], "改变更早的细化")
    charged = current[-4]
    old, new = previous[-1], current[-3]
    require(old["frame_id"] == new["frame_id"] == "291" and
            old["at_us"] == new["at_us"] == "32533008", "第 291 帧时刻不符")
    samples = read(HERE / "bill-feedback.csv.gz")
    latest = max((r for r in samples if r["processed_us"] != "NA"
                  and int(r["processed_us"]) <= int(new["at_us"])),
                 key=lambda r: int(r["processed_us"]))
    require((latest["seq"], latest["arrivals"], latest["scheduled"]) ==
            ("835", "", "290:1|290:2"), "最后一份报告必须只有补片请求")
    total = int(new["target"]) - max(0, int(charged["final_bytes"]) - int(charged["target"]))
    require(total == 1057 and int(new["step_accepted_bytes"]) <= total <
            int(old["step_accepted_bytes"]), "多步额度计算变化")
    require((old["final_qp"], new["final_qp"], old["final_bytes"], new["final_bytes"]) ==
            ("15", "17", "4932", "2564"), "编码结果变化")
    frames = [read(HERE / (n + "-frames.csv.gz")) for n in ("transit", "bill")]
    require([next(r["retry_bytes"] for r in items if r["frame_id"] == "291")
             for items in frames] == ["9324", "2306"], "重传量变化")
    print("第 291 帧原目标 3269 B，扣掉前次多用的 2212 B，试算额度 1057 B。")


def check_last_interval():
    key = "d2adb994471c2293"
    versions = ["quiet", "basic", "closing"]
    for arm, gains, extra in zip(versions, (3, 5, 6), (176, 85, -163)):
        rows = load(HERE / f"{arm}.csv")
        review = compare(rows)
        expected = {(key, "sent_bytes")} if extra > 0 else set()
        require(len(review.gains) == gains and review.losses == expected,
                f"{arm} 对横带退步有变化")
        require(int(rows[key]["sent_bytes"]) == 748989 + extra, f"{arm} 总量有变化")
    combined = compare(load(HERE / "closing.csv") | load(HERE / "closing-recheck.csv"))
    require(combined.worlds == 3 and len(combined.gains) == 18 and not combined.losses and
            len(combined.before) == 18 and combined.removed == {(key, "net_queue_dropped")}
            and not combined.added, "三场复验计分变化")
    frames = table("steps.csv")

    def steps(arm):
        return [{k: v for k, v in r.items() if k != "run"}
                for r in frames if r["run"] == arm]

    previous, now = steps("basic"), steps("closing")
    require(previous[:-1] == now[:-1] and len(now) == 7, "更早的细化发生变化")
    a, b = previous[-1], now[-1]
    require(a["frame_id"] == b["frame_id"] == "282" and
            a["final_bytes"] == b["final_bytes"] == "1679", "收尾码流有变化")
    packets = table("closing-pacing.csv")
    sizes = []
    for arm in versions[1:]:
        last = [p for p in packets if p["run"] == arm]
        require([p["kind"] for p in last] == ["original", "original", "parity"]
                and {p["at_us"] for p in last} == {a["captured_us"]}, "发包次序或时刻变化")
        sizes.append([int(p["wire_bytes"]) for p in last])
    x, y = sizes
    require(x == [1194, 555, 1200] and y == [946, 803, 952], "分片支出变化")
    require(sum(x) + x[1] == sum(y) + y[1] and y[1] == int(b["target"]),
            "一次尾片重发超支")
    arrivals = table("closing-arrivals.csv")
    require([r["arrived_us"] for r in arrivals] ==
            ["32971155", a["shown_us"], "32960489", b["shown_us"]], "原片到达变化")
    require(int(b["shown_us"]) - int(a["shown_us"]) == 1, "末帧实显差异变化")
    reports = table("closing-feedback.csv")
    require([r["nacks"] for r in reports] == ["", "282:1"]
            and all(r["processed_us"] == "NA" for r in reports)
            and a["retry_bytes"] == b["retry_bytes"] == "0", "末次反馈或补发变化")
    print("对 basic，末帧实显晚 1 µs。第 762 份反馈多请求一片，仿真结束前未处理。")
    print("第 282 帧原片合计不变，校验减少 248 B。单次补发尾片后的上界不变。")


def check_two_intervals():
    rows = load(HERE / "repeat.csv") | load(HERE / "repeat-recheck.csv")
    baseline = load(HERE / "gate.csv")
    closing = load(HERE / "closing-gate.csv")
    expected = {"1", "6", "9", "11"}
    require({r["seed"] for r in rows.values()} == expected and len(rows) == 4,
            "隔离四场种子不符")
    for key, observation in rows.items():
        prior = baseline if observation["seed"] == "11" else closing
        require(all(v == prior[key][k] for k, v in observation.items() if k != "wall_ms"),
                "隔离场不是预期的既有轨迹")
    current = compare(rows)
    require(len(current.gains) == 22 and not current.losses and len(current.before) == 21
            and not current.added and current.removed == {("d2adb994471c2293", "net_queue_dropped")},
            "可重复支出四场比较不同")
    frames = table("end11.csv")
    before = [r for r in frames if r["run"] == "closing-stage"]
    final = [r for r in frames if r["run"] == "repeat"]
    require([r["final_qp"] for r in before[:3]] == ["32", "27", "24"]
            and [r["final_qp"] for r in final[:3]] == ["32", "27", "26"], "首处选择不同")
    previous, opening = final[1:3]
    duration = 2 * int(opening["encoder_interval_us"]) - int(opening["queue_delay_us"])
    capacity = duration * int(opening["link_bps"]) // 8_000_000 - int(opening["queued_bytes"])
    price = int(previous["media_bytes"]) + int(previous["parity_bytes"])
    require((opening["frame_id"], previous["final_bytes"], capacity, price * 2) ==
            ("316", "1176", 4294, 4892), "两次交网定价不符")
    require(before[-1]["shown_us"] == "NA" and final[-1]["shown_us"] == "32986787",
            "末帧实显有变化")
    print("第 316 帧两拍可用 4294 B，按上次大小需要 4892 B。四场相对横带 22 进 0 退。")


if __name__ == "__main__":
    check_versions()
    check_charge()
    check_last_interval()
    check_two_intervals()
