"""从开编快照核对两个时钟的报价。只读取本地提交的合成回放。"""
import re
import runpy
from pathlib import Path

HERE = Path(__file__).resolve().parent
tools = runpy.run_path(str(HERE.parents[1] / "forecast" / "check.py"))
rows, replay, score, wire = (tools[name] for name in ("rows", "replay", "score", "wire"))


def read(name, frames):
    calls = rows(HERE / name)
    # 边界处最后一个任务仍在编码，未发布，不能按零字节训练或计分。
    assert len(calls) == len(frames) + 1
    assert calls[-1]["frame_id"] == "610"
    assert all(f["captured_us"] == c["at_us"] and f["frame_id"] == c["frame_id"]
               for f, c in zip(frames, calls))
    return {c["frame_id"]: c for c in calls[:-1]}


def recalculate(frames, calls):
    controls = {(c["at_us"], c["frame_id"]): c["detail"] for c in calls.values()}
    output = replay(frames, calls, controls, True)
    capture = replay([dict(f, fps="240") for f in frames], calls)
    assert len(capture) == len(output)
    combined = []
    for coarse, exact in zip(output, capture):
        assert coarse[:3] == exact[:3]
        combined.append(exact if exact[-1] else coarse)
    return output, capture, combined


def check_recorded(before, after, expected):
    targets = {str(at): value for at, _, _, value, _ in expected}
    changed = []
    pattern = r"predicted_bytes: (?:Some\((\d+)\)|None)"
    for key, old in before.items():
        value = after[key]["detail"]
        assert re.sub(pattern, "", old["detail"]) == re.sub(pattern, "", value)
        found = re.search(pattern, value)
        assert found
        observed = int(found[1]) if found[1] else None
        assert observed == targets.get(old["at_us"]), key
        if value != old["detail"]:
            changed.append((key, old["at_us"], old["step"], observed))
    print("报价改变", len(changed), "首次帧号、开编 µs、记录序号、新报价 B", changed[0])


def protected(points, timeline):
    measured = []
    over = missing = false = 0
    for at, _, _, quote, direct in points:
        row = timeline[at]
        assert row["queued_bytes"] == row["retry_bytes"] == row["extra_fec_permille"] == "0"
        assert row["base_fec_permille"] == "150"
        actual = int(row["media_bytes"]) + int(row["parity_bytes"])
        us = max(int(row["interval_us"]) - int(row["queue_delay_us"]), 0)
        available = int(row["link_bps"]) * us // 8_000_000
        predicted = wire(quote)
        measured.append((at, actual, 0, predicted, direct))
        over += actual > available
        missing += actual > available >= predicted
        false += predicted > available >= actual
    return (*score(measured, 3), over, missing, false)


def main():
    frames = rows(HERE.parent / "guarded" / "frames.csv.gz")
    before = read("before.csv.gz", frames)
    output, capture, combined = recalculate(frames, before)
    assert len(output) == 495
    print("仅采集拍", score(capture, 3), "缺少同间隔样本", sum(not p[-1] for p in capture))
    for start in (0, 3_000_000):
        a, b = (score([r for r in points if r[0] >= start], 3) for points in (output, combined))
        print("从", start, "µs 起，原片误差", a, "→", b)
        assert b[0] < a[0] and all(y <= x for x, y in zip(a, b))
    timeline = {int(r["captured_us"]): r for r in frames}
    a, b = (protected(points, timeline) for points in (output, combined))
    print("含保护误差及超支、漏报、多报", a, "→", b)
    assert b[0] < a[0] and all(y <= x for x, y in zip(a, b))
    check_recorded(before, read("after.csv.gz", frames), combined)
    assert (HERE / "tables.sha256").read_bytes() == (HERE.parent / "guarded/tables.sha256").read_bytes()


if __name__ == "__main__":
    main()
